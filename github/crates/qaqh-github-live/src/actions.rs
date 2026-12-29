use std::collections::BTreeSet;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use qaqh_github_types::{
    BackscrollLine, DecodedChannelToken, JobSummary, RepoSlug, StepSummary, WorkflowRunSummary,
    parse_run_conclusion, parse_run_status,
};
use serde::Deserialize;

use crate::error::LiveError;
use crate::http::{CachedJobHandle, GetOptions, WebHttpClient};

const MAX_LOG_REDIRECTS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobHandle {
    pub steps_endpoint: String,
    pub channel_tokens: Vec<String>,
}

pub async fn list_workflow_runs(
    client: &WebHttpClient,
    slug: &RepoSlug,
) -> Result<Vec<WorkflowRunSummary>, LiveError> {
    #[derive(Deserialize)]
    struct StateWire {
        status: String,
        #[serde(default)]
        conclusion: Option<String>,
    }
    #[derive(Deserialize)]
    struct BranchWire {
        name: Option<String>,
    }
    #[derive(Deserialize)]
    struct DescWire {
        #[serde(rename = "actorName")]
        actor_name: Option<String>,
        #[serde(rename = "linkText")]
        link_text: Option<String>,
    }
    #[derive(Deserialize)]
    struct RunWire {
        id: String,
        #[serde(rename = "runNumber")]
        run_number: Option<u64>,
        #[serde(rename = "workflowName")]
        workflow_name: String,
        state: StateWire,
        branch: Option<BranchWire>,
        title: String,
        #[serde(rename = "runUrl")]
        run_url: Option<String>,
        #[serde(rename = "aliveChannel")]
        alive_channel: Option<String>,
        description: Option<DescWire>,
    }
    #[derive(Deserialize)]
    struct RouteWire {
        #[serde(rename = "workflowRuns")]
        workflow_runs: Vec<RunWire>,
    }
    #[derive(Deserialize)]
    struct PayloadWire {
        #[serde(rename = "allWorkflowRunsRoute")]
        all_workflow_runs_route: RouteWire,
    }
    #[derive(Deserialize)]
    struct Envelope {
        payload: PayloadWire,
    }

    let path = format!("/{}/{}/actions", slug.owner(), slug.repo());
    let env: Envelope = client.get_json(&path, GetOptions::default()).await?;
    let mut out = Vec::with_capacity(env.payload.all_workflow_runs_route.workflow_runs.len());
    for run in env.payload.all_workflow_runs_route.workflow_runs {
        let id = run
            .id
            .parse::<u64>()
            .map_err(|_| LiveError::ContractDrift(format!("non-numeric run id {:?}", run.id)))?;
        let html_url = match run.run_url {
            Some(rel) if rel.starts_with('/') => format!("https://github.com{rel}"),
            Some(abs) => abs,
            None => format!("https://github.com/{}/{}/actions/runs/{id}", slug.owner(), slug.repo()),
        };
        out.push(WorkflowRunSummary {
            id,
            run_number: run.run_number,
            workflow_name: run.workflow_name,
            display_title: run.title,
            status: parse_run_status(&run.state.status),
            conclusion: run.state.conclusion.as_deref().map(parse_run_conclusion),
            head_branch: run.branch.and_then(|b| b.name),
            head_sha: run.description.as_ref().and_then(|d| d.link_text.clone()),
            actor: run.description.and_then(|d| d.actor_name),
            html_url,
            alive_channel: run.alive_channel,
        });
    }
    Ok(out)
}

pub async fn list_jobs(
    client: &WebHttpClient,
    slug: &RepoSlug,
    run_id: u64,
    attempt: u32,
) -> Result<Vec<JobSummary>, LiveError> {
    #[derive(Deserialize)]
    struct JobWire {
        id: u64,
        #[serde(rename = "displayName")]
        display_name: String,
        status: String,
        conclusion: Option<String>,
        href: Option<String>,
    }
    #[derive(Deserialize)]
    struct NonNested {
        jobs: Vec<JobWire>,
    }
    #[derive(Deserialize)]
    struct GroupWire {
        #[serde(rename = "nonNested")]
        non_nested: Option<NonNested>,
    }
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(rename = "jobGroups")]
        job_groups: Vec<GroupWire>,
    }

    let attempt = attempt.max(1);
    let path = format!(
        "/{}/{}/actions/runs/{run_id}/job_groups_batch?attempt={attempt}&batch=0&size=200",
        slug.owner(),
        slug.repo()
    );
    let env: Envelope = client.get_json(&path, GetOptions::default()).await?;
    let mut jobs = Vec::new();
    for group in env.job_groups {
        if let Some(nn) = group.non_nested {
            for job in nn.jobs {
                let html_url = job.href.map(|h| {
                    if h.starts_with('/') {
                        format!("https://github.com{h}")
                    } else {
                        h
                    }
                });
                jobs.push(JobSummary {
                    id: job.id,
                    name: job.display_name,
                    status: parse_run_status(&job.status),
                    conclusion: job.conclusion.as_deref().map(parse_run_conclusion),
                    html_url,
                    steps: Vec::new(),
                });
            }
        }
    }
    Ok(jobs)
}

/// Resolves check-run `job_id` -> internal `uiJobId` steps endpoint via `data-job-steps-url` in job HTML.
pub async fn resolve_job_handle(
    client: &WebHttpClient,
    slug: &RepoSlug,
    run_id: u64,
    job_id: u64,
) -> Result<JobHandle, LiveError> {
    let path = format!(
        "/{}/{}/actions/runs/{run_id}/job/{job_id}",
        slug.owner(),
        slug.repo()
    );
    if let Some(cached) = client.cached_job_handle(&path) {
        return Ok(JobHandle {
            steps_endpoint: cached.steps_endpoint,
            channel_tokens: cached.channel_tokens,
        });
    }
    let page = client.get(&path, GetOptions::html_page()).await?;
    if page.status == 404 {
        return Err(LiveError::NotFound(path));
    }
    if page.status != 200 {
        return Err(LiveError::Http(format!("GET {path} -> {}", page.status)));
    }
    let steps_endpoint = extract_job_steps_url(&page.text).ok_or_else(|| {
        LiveError::ContractDrift(
            "job page missing `data-job-steps-url` attribute (markup changed or session invalid)"
                .into(),
        )
    })?;
    let channel_tokens = channel_tokens_from_html(&page.text);
    client.store_job_handle(
        path,
        CachedJobHandle {
            steps_endpoint: steps_endpoint.clone(),
            channel_tokens: channel_tokens.clone(),
        },
    );
    Ok(JobHandle {
        steps_endpoint,
        channel_tokens,
    })
}

pub(crate) fn evict_job_handle(client: &WebHttpClient, slug: &RepoSlug, run_id: u64, job_id: u64) {
    let path = format!(
        "/{}/{}/actions/runs/{run_id}/job/{job_id}",
        slug.owner(),
        slug.repo()
    );
    client.evict_job_handle(&path);
}

pub async fn collect_run_channel_tokens(
    client: &WebHttpClient,
    slug: &RepoSlug,
    run_id: u64,
) -> Result<(Vec<String>, u32), LiveError> {
    let path = format!("/{}/{}/actions/runs/{run_id}", slug.owner(), slug.repo());
    let page = client.get(&path, GetOptions::html_page()).await?;
    if page.status != 200 {
        return Err(LiveError::Http(format!("GET {path} -> {}", page.status)));
    }
    let tokens = channel_tokens_from_html(&page.text);
    let attempt = parse_job_groups_attempt(&page.text).unwrap_or(1);
    Ok((tokens, attempt))
}

pub async fn list_steps(
    client: &WebHttpClient,
    steps_endpoint: &str,
) -> Result<Vec<StepSummary>, LiveError> {
    #[derive(Deserialize)]
    struct StepWire {
        id: String,
        name: String,
        number: u64,
        status: String,
        conclusion: Option<String>,
        started_at: Option<String>,
        completed_at: Option<String>,
        log_url: Option<String>,
    }

    let path = format!("{steps_endpoint}?change_id=0");
    let raw: Vec<StepWire> = client
        .get_json(
            &path,
            GetOptions {
                json: true,
                xhr: true,
                revalidate: false,
            },
        )
        .await?;
    Ok(raw
        .into_iter()
        .map(|s| StepSummary {
            id: Some(s.id),
            number: s.number,
            name: s.name,
            status: parse_run_status(&s.status),
            conclusion: s.conclusion.as_deref().map(parse_run_conclusion),
            started_at: s.started_at,
            completed_at: s.completed_at,
            log_url: s.log_url,
        })
        .collect())
}

pub async fn get_backscroll(
    client: &WebHttpClient,
    steps_endpoint: &str,
    step_id: &str,
) -> Result<Vec<BackscrollLine>, LiveError> {
    if step_id.trim().is_empty() || step_id.contains('/') || step_id.contains("..") {
        return Err(LiveError::InvalidInput(format!("invalid step_id {step_id:?}")));
    }
    #[derive(Deserialize)]
    struct BackscrollEnvelope {
        #[serde(default)]
        lines: Vec<BackscrollLine>,
    }
    let path = format!("{steps_endpoint}/{step_id}/backscroll");
    let env: BackscrollEnvelope = client
        .get_json(
            &path,
            GetOptions {
                json: true,
                xhr: true,
                revalidate: false,
            },
        )
        .await?;
    Ok(env.lines)
}

/// Fetches finished step plain-text log; follows github.com 307 redirect to Azure Blob WITHOUT cookies.
pub async fn step_log_text(client: &WebHttpClient, log_url: &str) -> Result<String, LiveError> {
    let mut current = log_url.to_owned();
    for _ in 0..MAX_LOG_REDIRECTS {
        if client.is_same_web_origin(&current) {
            let res = client
                .get(
                    &current,
                    GetOptions {
                        json: true,
                        xhr: true,
                        revalidate: false,
                    },
                )
                .await?;
            if res.status == 200 {
                return Ok(res.text.strip_prefix('\u{feff}').unwrap_or(&res.text).to_owned());
            }
            if (300..400).contains(&res.status)
                && let Some(loc) = res.location
            {
                current = loc;
                continue;
            }
            if res.status == 401 || res.status == 403 {
                return Err(LiveError::SessionExpired);
            }
            return Err(LiveError::Http(format!("GET {current} -> {}", res.status)));
        }
        return client.fetch_blob_without_cookies(&current).await;
    }
    Err(LiveError::RedirectLimit)
}

pub fn extract_job_steps_url(html: &str) -> Option<String> {
    let marker = "data-job-steps-url=\"";
    let (_, after) = html.split_once(marker)?;
    let (value, _) = after.split_once('"')?;
    if value.starts_with('/') && value.contains("/steps") && !value.contains("..") {
        Some(value.to_owned())
    } else {
        None
    }
}

pub fn parse_job_groups_attempt(html: &str) -> Option<u32> {
    let marker = "job_groups_batch?attempt=";
    let (_, after) = html.split_once(marker)?;
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().ok().filter(|n| *n > 0)
}

pub fn channel_tokens_from_html(html: &str) -> Vec<String> {
    let mut tokens = BTreeSet::new();
    for segment in html.split("data-channel=\"").skip(1) {
        if let Some((attr, _)) = segment.split_once('"') {
            for tok in attr.split_whitespace() {
                if !tok.is_empty() && tok.contains("--") {
                    tokens.insert(tok.to_owned());
                }
            }
        }
    }
    tokens.into_iter().collect()
}

pub fn decode_channel_token(token: &str) -> Option<DecodedChannelToken> {
    #[derive(Deserialize)]
    struct ChannelPayload {
        c: String,
        t: i64,
    }
    let (payload_b64, _hmac) = token.split_once("--")?;
    let bytes = STANDARD.decode(payload_b64).ok()?;
    let parsed: ChannelPayload = serde_json::from_slice(&bytes).ok()?;
    Some(DecodedChannelToken {
        name: parsed.c,
        issued_at: parsed.t,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_github_auth::{WebCookie, WebSession};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn extracts_steps_url_attempt_and_decodes_channel_tokens() {
        let payload = STANDARD.encode(r#"{"c":"check_suites:141493042051","t":1798472313}"#);
        let token = format!("{payload}--deadbeef1234");
        let html = format!(
            r#"<div data-job-steps-url="/QAQTam/QAQHarness/actions/runs/52327581743/jobs/135839484386/steps" data-channel="{token} invalid_no_dash">"jobGroupsFetchUrl":"/x/job_groups_batch?attempt=2"</div>"#
        );

        assert_eq!(
            extract_job_steps_url(&html).as_deref(),
            Some("/QAQTam/QAQHarness/actions/runs/52327581743/jobs/135839484386/steps")
        );
        assert_eq!(parse_job_groups_attempt(&html), Some(2));
        let tokens = channel_tokens_from_html(&html);
        assert_eq!(tokens, vec![token.clone()]);
        let decoded = decode_channel_token(&token).expect("decode");
        assert_eq!(decoded.name, "check_suites:141493042051");
        assert_eq!(decoded.issued_at, 1_798_472_313);
    }

    #[tokio::test]
    async fn step_log_307_redirect_never_leaks_github_cookies_to_blob() {
        let blob_listener = TcpListener::bind("127.0.0.1:0").await.expect("blob bind");
        let blob_addr = blob_listener.local_addr().expect("blob addr");
        let saw_cookie = Arc::new(Mutex::new(false));
        let saw_cookie_bg = Arc::clone(&saw_cookie);

        tokio::spawn(async move {
            if let Ok((mut sock, _)) = blob_listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or_default()).to_ascii_lowercase();
                if req.contains("cookie:") || req.contains("user_session") {
                    *saw_cookie_bg.lock().expect("lock") = true;
                }
                let body = "\u{feff}2026-12-29T01:02:03Z step ok\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let web_listener = TcpListener::bind("127.0.0.1:0").await.expect("web bind");
        let web_addr = web_listener.local_addr().expect("web addr");
        let blob_url = format!("http://{blob_addr}/step-logs-uuid.txt?sig=sas");

        tokio::spawn(async move {
            if let Ok((mut sock, _)) = web_listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 307 Temporary Redirect\r\nLocation: {blob_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let session = WebSession::from_cookies(
            vec![WebCookie {
                name: "user_session".into(),
                value: "super_secret_cookie".into(),
                domain: "github.com".into(),
                http_only: true,
                expires_unix: None,
            }],
            None,
            1_700_000_000,
        )
        .expect("session");
        let client =
            WebHttpClient::with_base_url(session, format!("http://{web_addr}")).expect("cli");
        let text = step_log_text(&client, "/QAQTam/QAQHarness/commit/abc/checks/1/logs/8")
            .await
            .expect("step log");
        assert_eq!(text, "2026-12-29T01:02:03Z step ok\n");
        assert!(
            !*saw_cookie.lock().expect("lock"),
            "github.com cookie must NEVER be sent to Azure Blob SAS URL"
        );
    }

    #[tokio::test]
    async fn backscroll_accepts_empty_object_when_step_just_started() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let body = "{}";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let session = WebSession::from_cookies(
            vec![WebCookie {
                name: "user_session".into(),
                value: "cookie_ok".into(),
                domain: "github.com".into(),
                http_only: true,
                expires_unix: None,
            }],
            None,
            1_700_000_000,
        )
        .expect("session");
        let client = WebHttpClient::with_base_url(session, format!("http://{addr}")).expect("cli");
        let lines = get_backscroll(
            &client,
            "/QAQTam/QAQHarness/actions/runs/1/jobs/2/steps",
            "step-uuid-1",
        )
        .await
        .expect("empty backscroll");
        assert!(lines.is_empty());
    }
}
