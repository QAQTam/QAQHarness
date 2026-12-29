use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use qaqh_github::auth::{
    FileCredentialStore, OAuthAppConfig, WebSession, default_credentials_path,
};
use qaqh_github::live::TailConfig;
use qaqh_github::types::{LiveEvent, RepoSlug};
use qaqh_github::{GitHubClient, GitHubClientConfig};
use serde_json::json;
use tokio::sync::mpsc;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("help");

    let store_path = std::env::var_os("QAQH_GITHUB_STORE")
        .map(PathBuf::from)
        .unwrap_or_else(default_credentials_path);
    let store = Arc::new(FileCredentialStore::new(store_path.clone()));
    let client = GitHubClient::new(
        store,
        GitHubClientConfig {
            oauth_app: Some(OAuthAppConfig::qaqh_default()),
            ..GitHubClientConfig::default()
        },
    );

    match cmd {
        "login" => {
            let device = client.start_oauth_device_flow().await?;
            println!("verification_uri: {}", device.verification_uri);
            println!("user_code:        {}", device.user_code);
            println!("expires_in:       {}s", device.expires_in_secs);
            println!("Waiting for authorization...");
            let cancel = AtomicBool::new(false);
            let snap = client.finish_oauth_device_flow(&device, &cancel).await?;
            println!("Signed in: {snap:?}");
            println!("Store: {}", store_path.display());
        }
        "probe-device" => {
            let device = client.start_oauth_device_flow().await?;
            println!("Device Flow endpoint OK!");
            println!("verification_uri: {}", device.verification_uri);
            println!("user_code:        {}", device.user_code);
            println!("expires_in:       {}s", device.expires_in_secs);
            println!("interval:         {}s", device.interval_secs);
        }
        "import-web" => {
            let path = args
                .get(1)
                .ok_or("usage: smoke import-web <storage-state.json>")?;
            let raw = std::fs::read_to_string(path)?;
            let session =
                WebSession::from_playwright_storage_state_json(&raw, chrono::Utc::now().timestamp())?;
            let names: Vec<String> = session.cookie_names().into_iter().map(ToOwned::to_owned).collect();
            client.save_web_session(session)?;
            println!("Imported web session ({} cookies: {:?})", names.len(), names);
            println!("Store: {}", store_path.display());
        }
        "status" => {
            let snap = client.auth_snapshot()?;
            println!("Store: {}", store_path.display());
            println!("Auth:  {snap:?}");
        }
        "runs" => {
            let repo = args.get(1).ok_or("usage: smoke runs <owner/repo>")?;
            let slug = RepoSlug::parse(repo)?;
            let api = client.api_client()?;
            let runs = api.list_workflow_runs(&slug, None, None, 10).await?;
            for r in runs {
                println!(
                    "#{:<12} {:?}/{:?}  {}  ({})",
                    r.id, r.status, r.conclusion, r.workflow_name, r.display_title
                );
            }
        }
        "tail" => {
            let repo = args.get(1).ok_or("usage: smoke tail <owner/repo> <run_id> [seconds]")?;
            let run_id: u64 = args
                .get(2)
                .ok_or("missing run_id")?
                .parse()?;
            let secs: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(60);
            let slug = RepoSlug::parse(repo)?;
            let (tx, mut rx) = mpsc::channel(64);
            let cfg = TailConfig {
                max_duration: Some(Duration::from_secs(secs)),
                ..TailConfig::default()
            };
            let handle = tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    match ev {
                        LiveEvent::StepsUpdated(steps) => {
                            println!("[steps] count={}", steps.len());
                        }
                        LiveEvent::BackscrollLines {
                            step_number,
                            step_name,
                            lines,
                        } => {
                            for line in lines {
                                println!("[step {step_number} · {step_name}] {}", line.line);
                            }
                        }
                        LiveEvent::AliveMessage { channel, reason, .. } => {
                            println!("[alive] {channel} ({reason:?})");
                        }
                        LiveEvent::Degraded(notice) => {
                            eprintln!("[degraded] {}: {}", notice.source, notice.reason);
                        }
                        LiveEvent::Done => {
                            println!("[done]");
                            break;
                        }
                    }
                }
            });
            client.tail_job_live(&slug, run_id, None, cfg, tx).await?;
            let _ = handle.await;
        }
        "probe-mcp" => {
            let token = client.oauth_token()?;
            let http = reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()?;
            let resp = http
                .post("https://api.githubcopilot.com/mcp/")
                .header(reqwest::header::AUTHORIZATION, token.authorization_header())
                .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .json(&json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {},
                        "clientInfo": { "name": "qaqh-github-smoke", "version": "27.12.0" }
                    }
                }))
                .send()
                .await?;
            let status = resp.status();
            let text = resp.text().await?;
            let preview: String = text.chars().take(400).collect();
            println!("MCP initialize status: {status}");
            println!("MCP response preview:  {preview}");
        }
        _ => {
            println!("Usage: cargo run --manifest-path github/Cargo.toml -p qaqh-github --example smoke -- <cmd>");
            println!("Commands: probe-device | login | import-web <path> | status | runs <o/r> | tail <o/r> <run_id> [secs] | probe-mcp");
        }
    }

    Ok(())
}
