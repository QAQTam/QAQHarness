//! 原生 `qaqh-github` 执行桥：替代 `gh` CLI 子进程，统一读写 `~/.qaqh/github/credentials.enc`。
//! 仅在解析本地仓库 `origin` URL 时调用一次只读 `git remote get-url origin`（清洗敏感环境变量 + 强制超时）。

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use gpui_kit::AsyncApp;
use qaqh_github::auth::{CdpLoginConfig, DeviceCodeResponse, FileCredentialStore, OAuthAppConfig};
use qaqh_github::types::{AuthSnapshot, RepoSlug};
use qaqh_github::{GitHubClient, GitHubClientConfig};

use super::parser::{merge_job_payload, parse_payload};
use super::types::{GitHubCardData, GitHubRef};

const GIT_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GhAuthStatus {
    Ready {
        login: Option<String>,
        has_web_session: bool,
    },
    Unauthenticated(String),
    Unavailable(String),
}

impl GhAuthStatus {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    pub fn has_web_session(&self) -> bool {
        matches!(
            self,
            Self::Ready {
                has_web_session: true,
                ..
            }
        )
    }
}

pub fn shared_client() -> GitHubClient {
    let store = Arc::new(FileCredentialStore::default_location());
    GitHubClient::new(
        store,
        GitHubClientConfig {
            oauth_app: Some(OAuthAppConfig::qaqh_default()),
            ..GitHubClientConfig::default()
        },
    )
}

/// Runs a `tokio`-backed future on `qaqh-client`'s shared Tokio runtime and awaits completion on GPUI's executor.
pub async fn run_on_tokio<F, T>(future: F) -> Result<T, String>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = futures::channel::oneshot::channel();
    qaqh_gpui_wire::runtime_handle().spawn(async move {
        let out = future.await;
        let _ = tx.send(out);
    });
    rx.await.map_err(|_| "GitHub 后台任务已取消".to_owned())
}

pub async fn check_auth_status(cx: &AsyncApp) -> GhAuthStatus {
    cx.background_executor()
        .spawn(async move {
            let client = shared_client();
            match client.auth_snapshot() {
                Ok(snap) if snap.capabilities.has_oauth_token => GhAuthStatus::Ready {
                    login: snap.login,
                    has_web_session: snap.capabilities.has_web_session,
                },
                Ok(_) => GhAuthStatus::Unauthenticated("尚未登录 GitHub OAuth".into()),
                Err(err) => GhAuthStatus::Unavailable(err.to_string()),
            }
        })
        .await
}

pub async fn start_device_login() -> Result<DeviceCodeResponse, String> {
    let client = shared_client();
    run_on_tokio(async move {
        client
            .start_oauth_device_flow()
            .await
            .map_err(|err| err.to_string())
    })
    .await?
}

pub async fn finish_device_login(
    device: DeviceCodeResponse,
    cancel: Arc<AtomicBool>,
) -> Result<AuthSnapshot, String> {
    let client = shared_client();
    run_on_tokio(async move {
        client
            .finish_oauth_device_flow(&device, &cancel)
            .await
            .map_err(|err| err.to_string())
    })
    .await?
}

pub async fn capture_web_session_cdp(cancel: Arc<AtomicBool>) -> Result<AuthSnapshot, String> {
    let client = shared_client();
    run_on_tokio(async move {
        client
            .capture_web_session_via_cdp(&CdpLoginConfig::default(), &cancel)
            .await
            .map_err(|err| err.to_string())
    })
    .await?
}

pub async fn clear_credentials(cx: &AsyncApp) -> Result<(), String> {
    cx.background_executor()
        .spawn(async move {
            shared_client()
                .clear_all_credentials()
                .map_err(|err| err.to_string())
        })
        .await
}

pub async fn rerun_failed_jobs(slug: RepoSlug, run_id: u64) -> Result<(), String> {
    let client = shared_client();
    run_on_tokio(async move {
        let api = client.api_client().map_err(|err| err.to_string())?;
        api.rerun_failed_jobs(&slug, run_id)
            .await
            .map_err(|err| err.to_string())
    })
    .await?
}

pub async fn cancel_workflow_run(slug: RepoSlug, run_id: u64) -> Result<(), String> {
    let client = shared_client();
    run_on_tokio(async move {
        let api = client.api_client_refreshed().await.map_err(|err| err.to_string())?;
        api.cancel_workflow_run(&slug, run_id)
            .await
            .map_err(|err| err.to_string())
    })
    .await?
}

pub async fn list_viewer_repos(
    filter: qaqh_github::types::RepoListFilter,
) -> Result<Vec<qaqh_github::types::RepoListItem>, String> {
    let client = shared_client();
    run_on_tokio(async move {
        let api = client.api_client_refreshed().await.map_err(|err| err.to_string())?;
        api.list_viewer_repos(&filter)
            .await
            .map_err(|err| err.to_string())
    })
    .await?
}

pub async fn fetch_remote_repo_runs(
    slug: RepoSlug,
    branch: Option<String>,
) -> Result<Vec<qaqh_github::types::WorkflowRunSummary>, String> {
    let client = shared_client();
    run_on_tokio(async move {
        let api = client.api_client_refreshed().await.map_err(|err| err.to_string())?;
        api.list_workflow_runs(&slug, branch.as_deref(), None, 20)
            .await
            .map_err(|err| err.to_string())
    })
    .await?
}

pub async fn fetch_remote_repo_pulls(
    slug: RepoSlug,
) -> Result<Vec<qaqh_github::types::PullListItem>, String> {
    let client = shared_client();
    run_on_tokio(async move {
        let api = client.api_client_refreshed().await.map_err(|err| err.to_string())?;
        api.list_pulls(&slug, qaqh_github::types::PullFilter::Open, 30)
            .await
            .map_err(|err| err.to_string())
    })
    .await?
}

pub async fn fetch_remote_repo_issues(
    slug: RepoSlug,
) -> Result<Vec<qaqh_github::types::IssueSummary>, String> {
    let client = shared_client();
    run_on_tokio(async move {
        let api = client.api_client_refreshed().await.map_err(|err| err.to_string())?;
        api.list_issues(&slug, qaqh_github::types::IssueFilter::Open, 30)
            .await
            .map_err(|err| err.to_string())
    })
    .await?
}

pub async fn fetch_remote_repo_releases(
    slug: RepoSlug,
) -> Result<Vec<qaqh_github::types::ReleaseDetail>, String> {
    let client = shared_client();
    run_on_tokio(async move {
        let api = client.api_client_refreshed().await.map_err(|err| err.to_string())?;
        api.list_releases(&slug, 20)
            .await
            .map_err(|err| err.to_string())
    })
    .await?
}

pub async fn fetch_card(reference: &GitHubRef, _cx: &AsyncApp) -> Result<GitHubCardData, ()> {
    let endpoint = reference.api_endpoint();
    let job_endpoint = reference.job_api_endpoint();
    let client = shared_client();

    let (payload, job_payload) = run_on_tokio(async move {
        let api = client.api_client().ok()?;
        let main = api.get_repo_endpoint_json(&endpoint).await.ok()?;
        let job = match job_endpoint {
            Some(ep) => api.get_repo_endpoint_json(&ep).await.ok(),
            None => None,
        };
        Some((main, job))
    })
    .await
    .ok()
    .flatten()
    .ok_or(())?;

    let mut data = parse_payload(reference, &payload)?;
    if let (GitHubCardData::ActionRun(meta), Some(job_json)) = (&mut data, job_payload) {
        merge_job_payload(meta, &job_json);
    }
    Ok(data)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RemoteResolveError {
    NotGitRepo,
    NotGitHub(String),
    Failed(String),
}

/// Resolves a GitHub `owner/repo` slug from configured remotes (tracking remote → `origin` → first GitHub remote).
pub(crate) async fn resolve_origin_slug(
    cwd: &Path,
    cx: &AsyncApp,
) -> Result<RepoSlug, RemoteResolveError> {
    let remotes_out = run_git_readonly(cwd, &["remote", "-v"], cx).await?;
    let remotes = parse_fetch_remotes(&remotes_out);
    if remotes.is_empty() {
        return Err(RemoteResolveError::NotGitHub(
            "此工作区未配置远端仓库".into(),
        ));
    }
    let tracking = match run_git_readonly(cwd, &["rev-parse", "--abbrev-ref", "HEAD"], cx).await {
        Ok(branch) => {
            let b = branch.trim();
            if !b.is_empty() && b != "HEAD" {
                run_git_readonly(cwd, &["config", "--get", &format!("branch.{b}.remote")], cx)
                    .await
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            } else {
                None
            }
        }
        Err(_) => None,
    };
    pick_github_remote(&remotes, tracking.as_deref())
        .map(|(_, slug)| slug)
        .ok_or_else(|| {
            let first = remotes
                .first()
                .map(|(_, u)| u.as_str())
                .unwrap_or("");
            RemoteResolveError::NotGitHub(format!("未找到 GitHub 远端：{first}"))
        })
}

fn parse_fetch_remotes(stdout: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(url), Some(kind)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if kind == "(fetch)" && !out.iter().any(|(n, _): &(String, String)| n == name) {
            out.push((name.to_owned(), url.to_owned()));
        }
    }
    out
}

fn pick_github_remote(
    remotes: &[(String, String)],
    tracking: Option<&str>,
) -> Option<(String, RepoSlug)> {
    if let Some(tr) = tracking
        && let Some((_, url)) = remotes.iter().find(|(n, _)| n == tr)
        && let Some(slug) = RepoSlug::from_remote_url(url)
    {
        return Some((tr.to_owned(), slug));
    }
    if let Some((_, url)) = remotes.iter().find(|(n, _)| n == "origin")
        && let Some(slug) = RepoSlug::from_remote_url(url)
    {
        return Some(("origin".to_owned(), slug));
    }
    remotes
        .iter()
        .find_map(|(n, url)| RepoSlug::from_remote_url(url).map(|slug| (n.clone(), slug)))
}

async fn run_git_readonly(
    cwd: &Path,
    args: &[&str],
    cx: &AsyncApp,
) -> Result<String, RemoteResolveError> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    scrub_env(&mut cmd);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| RemoteResolveError::Failed(format!("无法启动 git: {err}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| RemoteResolveError::Failed("git 没有 stdout".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| RemoteResolveError::Failed("git 没有 stderr".into()))?;

    let out_task = cx.background_executor().spawn(async move {
        let mut buf = Vec::new();
        let _ = stdout.take(16 * 1024).read_to_end(&mut buf);
        buf
    });
    let err_task = cx.background_executor().spawn(async move {
        let mut buf = Vec::new();
        let _ = stderr.take(4 * 1024).read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + GIT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(RemoteResolveError::Failed("git remote 超时".into()));
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RemoteResolveError::Failed(err.to_string()));
            }
        }
    };

    if !status.success() {
        let err_bytes = err_task.await;
        let text = String::from_utf8_lossy(&err_bytes).to_ascii_lowercase();
        if text.contains("not a git repository") {
            return Err(RemoteResolveError::NotGitRepo);
        }
        return Err(RemoteResolveError::Failed(
            String::from_utf8_lossy(&err_bytes).trim().to_owned(),
        ));
    }

    let out_bytes = out_task.await;
    Ok(String::from_utf8_lossy(&out_bytes).trim().to_owned())
}

fn should_strip_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper.starts_with("QAQH_")
        || upper.starts_with("DSH_")
        || upper.contains("KEY")
        || upper.contains("PASSWORD")
        || upper.contains("SECRET")
        || upper.contains("TOKEN")
}

fn scrub_env(cmd: &mut Command) {
    cmd.env_clear();
    for (key, value) in std::env::vars_os() {
        let strip = key.to_str().is_some_and(should_strip_env_key);
        if !strip {
            cmd.env(key, value);
        }
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0");
}

#[cfg(test)]
mod tests {
    use super::{parse_fetch_remotes, pick_github_remote, should_strip_env_key};

    #[test]
    fn resolves_github_remote_across_multi_remote_repos() {
        let stdout = "\
origin\thttps://gitee.com/team/repo.git (fetch)
origin\thttps://gitee.com/team/repo.git (push)
github\thttps://github.com/QAQTam/QAQHarness.git (fetch)
github\thttps://github.com/QAQTam/QAQHarness.git (push)
";
        let remotes = parse_fetch_remotes(stdout);
        assert_eq!(remotes.len(), 2);
        let (name, slug) = pick_github_remote(&remotes, Some("origin")).expect("picks github");
        assert_eq!(name, "github");
        assert_eq!(slug.name_with_owner(), "QAQTam/QAQHarness");

        let only_gitee = vec![("origin".into(), "https://gitee.com/team/repo.git".into())];
        assert!(pick_github_remote(&only_gitee, None).is_none());
    }

    #[test]
    fn strips_sensitive_env_vars_and_keeps_system_vars() {
        assert!(should_strip_env_key("QAQH_API_KEY"));
        assert!(should_strip_env_key("GH_TOKEN"));
        assert!(should_strip_env_key("OPENAI_API_KEY"));
        assert!(should_strip_env_key("MY_SECRET"));
        assert!(should_strip_env_key("DB_PASSWORD"));
        assert!(!should_strip_env_key("PATH"));
        assert!(!should_strip_env_key("HOME"));
    }
}
