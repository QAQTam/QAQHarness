//! 受限本地 `gh api` 执行器：
//! - 清洗敏感环境变量，防止宿主 API Key/Token 泄露到子进程；
//! - 强制超时与 stdout 字节上限（Fail-Closed，防 OOM/挂死）。

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use gpui_kit::AsyncApp;
use serde_json::Value;

use super::parser::{merge_job_payload, parse_payload};
use super::types::{GitHubCardData, GitHubRef};

const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(45);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GhAuthStatus {
    Ready,
    Unauthenticated(String),
    MissingTool,
    Unavailable(String),
}

pub async fn check_auth_status(cx: &AsyncApp) -> GhAuthStatus {
    let mut cmd = Command::new("gh");
    cmd.args(["auth", "status", "--hostname", "github.com"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    scrub_env(&mut cmd);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return GhAuthStatus::MissingTool;
        }
        Err(err) => return GhAuthStatus::Unavailable(err.to_string()),
    };

    let stderr = child.stderr.take();
    let stdout = child.stdout.take();
    let err_task = cx.background_executor().spawn(async move {
        let mut buf = Vec::new();
        if let Some(s) = stderr {
            let _ = s.take(16 * 1024).read_to_end(&mut buf);
        }
        if buf.is_empty()
            && let Some(s) = stdout
        {
            let _ = s.take(16 * 1024).read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + FETCH_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err("gh auth status 超时".to_owned());
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(err.to_string());
            }
        }
    };

    match status {
        Ok(s) if s.success() => GhAuthStatus::Ready,
        Ok(_) => {
            let bytes = err_task.await;
            let text = String::from_utf8_lossy(&bytes);
            let first = text
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("未登录 GitHub CLI")
                .to_owned();
            GhAuthStatus::Unauthenticated(first)
        }
        Err(msg) => GhAuthStatus::Unavailable(msg),
    }
}

pub async fn fetch_card(reference: &GitHubRef, cx: &AsyncApp) -> Result<GitHubCardData, ()> {
    let endpoint = reference.api_endpoint();
    let payload = gh_api_json(&endpoint, cx).await?;
    let mut data = parse_payload(reference, &payload)?;

    if let (GitHubCardData::ActionRun(meta), Some(job_endpoint)) =
        (&mut data, reference.job_api_endpoint())
        && let Ok(job_payload) = gh_api_json(&job_endpoint, cx).await
    {
        merge_job_payload(meta, &job_payload);
    }

    Ok(data)
}

async fn gh_api_json(endpoint: &str, cx: &AsyncApp) -> Result<Value, ()> {
    let mut cmd = Command::new("gh");
    cmd.args(["api", "--hostname", "github.com", endpoint])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    scrub_env(&mut cmd);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    let mut child = cmd.spawn().map_err(|_| ())?;
    let stdout = child.stdout.take().ok_or(())?;
    let read_task = cx.background_executor().spawn(async move {
        let mut buf = Vec::new();
        let mut limited = stdout.take((MAX_OUTPUT_BYTES + 1) as u64);
        let _ = limited.read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + FETCH_TIMEOUT;
    let exited_ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(());
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(());
            }
        }
    };
    if !exited_ok {
        return Err(());
    }
    let bytes = read_task.await;
    if bytes.len() > MAX_OUTPUT_BYTES {
        return Err(());
    }
    serde_json::from_slice(&bytes).map_err(|_| ())
}

pub(crate) const GH_JSON_MAX_BYTES: usize = 1024 * 1024;
pub(crate) const GH_LOG_TAIL_BYTES: usize = 48 * 1024;

pub(crate) enum GhCapture {
    /// 超过上限则失败，并继续排空管道，避免子进程堵死。
    Exact { max_bytes: usize },
    /// 只保留末尾字节（失败日志的有用部分在尾部）。
    Tail { max_bytes: usize },
}

pub(crate) struct GhOutput {
    pub bytes: Vec<u8>,
    pub truncated: bool,
}

pub(crate) enum GhExecError {
    MissingTool,
    Failed(String),
}

pub(crate) async fn gh_exec(
    args: &[&str],
    cwd: &Path,
    mode: GhCapture,
    cx: &AsyncApp,
) -> Result<GhOutput, GhExecError> {
    let mut cmd = Command::new("gh");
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

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(GhExecError::MissingTool);
        }
        Err(err) => return Err(GhExecError::Failed(err.to_string())),
    };
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| GhExecError::Failed("gh 没有 stdout".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| GhExecError::Failed("gh 没有 stderr".into()))?;
    let keep_tail = matches!(mode, GhCapture::Tail { .. });
    let max_bytes = match mode {
        GhCapture::Exact { max_bytes } | GhCapture::Tail { max_bytes } => max_bytes,
    };
    let out_task = cx
        .background_executor()
        .spawn(async move { read_capped(stdout, max_bytes, keep_tail) });
    let err_task = cx.background_executor().spawn(async move {
        let mut buf = Vec::new();
        let mut limited = stderr.take(8 * 1024);
        let _ = limited.read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + FETCH_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(GhExecError::Failed("gh 超时".into()));
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GhExecError::Failed(err.to_string()));
            }
        }
    };
    let stdout = out_task.await.map_err(GhExecError::Failed)?;
    if !status.success() {
        let err_bytes = err_task.await;
        let text = String::from_utf8_lossy(&err_bytes);
        let line = first_stderr_line(&text);
        return Err(GhExecError::Failed(if line.is_empty() {
            format!("gh 退出码 {}", status.code().unwrap_or(-1))
        } else {
            // 分类需要看到 "not a git repository" 这类子串，保留截断后的全文。
            let mut full = text.trim().to_owned();
            if full.chars().count() > 800 {
                full = full.chars().take(800).collect();
            }
            full
        }));
    }
    if stdout.truncated && !keep_tail {
        return Err(GhExecError::Failed("gh 输出超过上限".into()));
    }
    Ok(GhOutput {
        bytes: stdout.bytes,
        truncated: stdout.truncated,
    })
}

struct CappedRead {
    bytes: Vec<u8>,
    truncated: bool,
}

fn read_capped(
    mut reader: impl Read,
    max_bytes: usize,
    keep_tail: bool,
) -> Result<CappedRead, String> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let mut truncated = false;
    loop {
        let n = reader.read(&mut tmp).map_err(|err| err.to_string())?;
        if n == 0 {
            break;
        }
        if keep_tail {
            buf.extend_from_slice(&tmp[..n]);
            if buf.len() > max_bytes {
                truncated = true;
                let drop_n = buf.len() - max_bytes;
                buf.drain(..drop_n);
            }
        } else if truncated {
            // 继续排空，避免子进程因管道写满阻塞到超时。
        } else if buf.len() + n > max_bytes {
            truncated = true;
            buf.clear();
        } else {
            buf.extend_from_slice(&tmp[..n]);
        }
    }
    Ok(CappedRead {
        bytes: buf,
        truncated,
    })
}

fn first_stderr_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .chars()
        .take(240)
        .collect()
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
    cmd.env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_PAGER", "")
        .env("NO_COLOR", "1")
        .env("CLICOLOR", "0");
}

#[cfg(test)]
mod tests {
    use super::should_strip_env_key;

    #[test]
    fn strips_sensitive_env_vars_and_keeps_system_vars() {
        assert!(should_strip_env_key("QAQH_API_KEY"));
        assert!(should_strip_env_key("GH_TOKEN"));
        assert!(should_strip_env_key("OPENAI_API_KEY"));
        assert!(should_strip_env_key("MY_SECRET"));
        assert!(should_strip_env_key("DB_PASSWORD"));
        assert!(!should_strip_env_key("PATH"));
        assert!(!should_strip_env_key("HOME"));
        assert!(!should_strip_env_key("GH_CONFIG_DIR"));
    }
}
