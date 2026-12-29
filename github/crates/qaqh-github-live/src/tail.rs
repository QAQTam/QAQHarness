use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

use qaqh_github_types::{
    BackscrollLine, DegradationNotice, LiveEvent, RepoSlug, RunStatus, StepSummary, strip_ansi_csi,
};
use tokio::sync::mpsc;

use crate::actions::{
    collect_run_channel_tokens, get_backscroll, list_jobs, list_steps, resolve_job_handle,
};
use crate::alive::{AliveClient, AliveOptions};
use crate::error::LiveError;
use crate::http::WebHttpClient;

const MAX_SEEN_LINE_IDS: usize = 8192;

#[derive(Debug, Clone)]
pub struct TailConfig {
    pub backscroll_interval: Duration,
    pub status_fallback_interval: Duration,
    pub enable_alive: bool,
    pub keep_ansi: bool,
    pub max_duration: Option<Duration>,
}

impl Default for TailConfig {
    fn default() -> Self {
        Self {
            backscroll_interval: Duration::from_secs(3),
            status_fallback_interval: Duration::from_secs(20),
            enable_alive: true,
            keep_ansi: false,
            max_duration: None,
        }
    }
}

/// Bounded O(1)-amortized deduplication ring for backscroll line IDs.
#[derive(Default)]
struct BoundedSeenIds {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl BoundedSeenIds {
    fn clear(&mut self) {
        self.set.clear();
        self.order.clear();
    }

    fn insert_if_new(&mut self, id: &str) -> bool {
        if self.set.contains(id) {
            return false;
        }
        while self.order.len() >= MAX_SEEN_LINE_IDS {
            if let Some(evicted) = self.order.pop_front() {
                self.set.remove(&evicted);
            }
        }
        self.set.insert(id.to_owned());
        self.order.push_back(id.to_owned());
        true
    }
}

pub struct HybridJobTailer {
    client: WebHttpClient,
}

impl HybridJobTailer {
    pub fn new(client: WebHttpClient) -> Self {
        Self { client }
    }

    /// Streams step updates and live backscroll progress lines into `tx` until completion or cancel.
    pub async fn run(
        &self,
        slug: &RepoSlug,
        run_id: u64,
        job_id: Option<u64>,
        cfg: TailConfig,
        tx: mpsc::Sender<LiveEvent>,
    ) -> Result<(), LiveError> {
        let resolved_job_id = match job_id {
            Some(id) => id,
            None => {
                let jobs = list_jobs(&self.client, slug, run_id, 1).await?;
                jobs.into_iter()
                    .find(|j| j.status.is_active())
                    .map(|j| j.id)
                    .ok_or_else(|| {
                        LiveError::NotFound(format!("no active job in {slug}#{run_id}"))
                    })?
            }
        };

        let handle = resolve_job_handle(&self.client, slug, run_id, resolved_job_id).await?;
        let mut tokens = handle.channel_tokens;
        if cfg.enable_alive
            && let Ok((run_tokens, _)) = collect_run_channel_tokens(&self.client, slug, run_id).await
        {
            for tok in run_tokens {
                if !tokens.contains(&tok) {
                    tokens.push(tok);
                }
            }
        }

        let mut alive = if cfg.enable_alive && !tokens.is_empty() {
            match AliveClient::connect(self.client.clone(), tokens, AliveOptions::default()).await {
                Ok(stream) => Some(stream),
                Err(err) => {
                    let _ = tx
                        .send(LiveEvent::Degraded(DegradationNotice {
                            source: "alive_ws".into(),
                            reason: format!("alive socket unavailable, using polling: {err}"),
                        }))
                        .await;
                    None
                }
            }
        } else {
            None
        };

        let deadline = cfg.max_duration.map(|d| Instant::now() + d);
        let mut steps: Vec<StepSummary> = Vec::new();
        let mut prev_sig = String::new();
        let mut current_step_id: Option<String> = None;
        let mut seen = BoundedSeenIds::default();
        let mut last_status_at = Instant::now() - cfg.status_fallback_interval;
        let mut woken = true;

        loop {
            if tx.is_closed() {
                break;
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                break;
            }

            if steps.is_empty()
                || woken
                || last_status_at.elapsed() >= cfg.status_fallback_interval
            {
                steps = list_steps(&self.client, &handle.steps_endpoint).await?;
                last_status_at = Instant::now();
                woken = false;
                let sig = steps_signature(&steps);
                if sig != prev_sig {
                    prev_sig = sig;
                    if tx.send(LiveEvent::StepsUpdated(steps.clone())).await.is_err() {
                        break;
                    }
                }
            }

            if let Some(running) = steps.iter().find(|s| s.status == RunStatus::InProgress) {
                if let Some(step_id) = running.id.as_deref() {
                    if current_step_id.as_deref() != Some(step_id) {
                        current_step_id = Some(step_id.to_owned());
                        seen.clear();
                    }
                    let raw_lines =
                        get_backscroll(&self.client, &handle.steps_endpoint, step_id).await?;
                    let mut fresh = Vec::new();
                    for item in raw_lines {
                        if seen.insert_if_new(&item.id) {
                            let line = if cfg.keep_ansi {
                                item.line.trim_end().to_owned()
                            } else {
                                strip_ansi_csi(&item.line)
                            };
                            fresh.push(BackscrollLine { id: item.id, line });
                        }
                    }
                    if !fresh.is_empty()
                        && tx
                            .send(LiveEvent::BackscrollLines {
                                step_number: running.number,
                                step_name: running.name.clone(),
                                lines: fresh,
                            })
                            .await
                            .is_err()
                    {
                        break;
                    }
                }
            } else if !steps.iter().any(|s| s.status.is_active()) {
                let _ = tx.send(LiveEvent::Done).await;
                break;
            }

            // Wait for either the backscroll cadence or an alive push wakeup.
            let wait_for = match deadline {
                Some(d) => cfg
                    .backscroll_interval
                    .min(d.saturating_duration_since(Instant::now())),
                None => cfg.backscroll_interval,
            };
            if let Some(stream) = alive.as_mut() {
                tokio::select! {
                    _ = tokio::time::sleep(wait_for) => {}
                    maybe_frame = stream.next_frame() => {
                        match maybe_frame {
                            Some(frame) if frame.is_actions_status_message() => {
                                woken = true;
                                if let Some(ch) = frame.ch.clone() {
                                    let _ = tx.send(LiveEvent::AliveMessage {
                                        channel: ch,
                                        offset: frame.off.clone(),
                                        reason: frame.extract_reason(),
                                        status: frame.extract_status(),
                                        conclusion: frame.extract_conclusion(),
                                    }).await;
                                }
                            }
                            Some(_) => {}
                            None => {
                                alive = None;
                            }
                        }
                    }
                }
            } else {
                tokio::time::sleep(wait_for).await;
            }
        }

        if let Some(stream) = alive {
            stream.close();
        }
        Ok(())
    }
}

fn steps_signature(steps: &[StepSummary]) -> String {
    let mut out = String::new();
    for s in steps {
        out.push_str(&format!("{}:{:?}:{:?}|", s.number, s.status, s.conclusion));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_github_auth::{WebCookie, WebSession};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn hybrid_tailer_deduplicates_backscroll_lines_and_finishes_cleanly() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let step_poll_count = Arc::new(AtomicUsize::new(0));
        let poll_bg = Arc::clone(&step_poll_count);

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("");

                let (content_type, body) = if path.ends_with("/job/161838255856") {
                    (
                        "text/html",
                        r#"<div data-job-steps-url="/QAQTam/QAQHarness/actions/runs/52327581743/jobs/135839484386/steps"></div>"#.to_owned(),
                    )
                } else if path.contains("/steps?change_id=0") {
                    let count = poll_bg.fetch_add(1, Ordering::SeqCst);
                    if count == 0 {
                        (
                            "application/json",
                            r#"[{"id":"step-uuid-8","name":"Build core","number":8,"status":"in_progress","conclusion":null,"started_at":"2026-12-29T00:00:00Z","completed_at":null,"log_url":null}]"#.to_owned(),
                        )
                    } else {
                        (
                            "application/json",
                            r#"[{"id":"step-uuid-8","name":"Build core","number":8,"status":"completed","conclusion":"success","started_at":"2026-12-29T00:00:00Z","completed_at":"2026-12-29T00:01:00Z","log_url":null}]"#.to_owned(),
                        )
                    }
                } else if path.ends_with("/step-uuid-8/backscroll") {
                    (
                        "application/json",
                        r#"{"lines":[{"id":"1-1","line":"\u001b[32mBuilding 1/2\u001b[0m"},{"id":"1-1","line":"duplicate"},{"id":"1-2","line":"Building 2/2"}]}"#.to_owned(),
                    )
                } else {
                    ("text/plain", "not found".to_owned())
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let session = WebSession::from_cookies(
            vec![WebCookie {
                name: "user_session".into(),
                value: "cookie_val".into(),
                domain: "github.com".into(),
                http_only: true,
                expires_unix: None,
            }],
            None,
            1_700_000_000,
        )
        .expect("session");
        let client = WebHttpClient::with_base_url(session, format!("http://{addr}")).expect("cli");
        let tailer = HybridJobTailer::new(client);
        let slug = RepoSlug::parse("QAQTam/QAQHarness").expect("slug");

        let (tx, mut rx) = mpsc::channel(32);
        let cfg = TailConfig {
            backscroll_interval: Duration::from_millis(20),
            status_fallback_interval: Duration::from_millis(20),
            enable_alive: false,
            keep_ansi: false,
            max_duration: Some(Duration::from_secs(5)),
        };

        tailer
            .run(&slug, 52327581743, Some(161838255856), cfg, tx)
            .await
            .expect("tail run");

        let mut received_lines = Vec::new();
        let mut saw_done = false;
        while let Some(ev) = rx.recv().await {
            match ev {
                LiveEvent::BackscrollLines { lines, .. } => received_lines.extend(lines),
                LiveEvent::Done => saw_done = true,
                _ => {}
            }
        }
        assert!(saw_done);
        assert_eq!(received_lines.len(), 2);
        assert_eq!(received_lines[0].line, "Building 1/2");
        assert_eq!(received_lines[1].line, "Building 2/2");
    }
}
