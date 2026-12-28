
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;

use tokio::io::AsyncWriteExt;

use qaqh_config_schema::hooks::config::HandlerKind;
use qaqh_config_schema::hooks::event::{HookEventEnvelope, GATE_EXIT_CODE, MAX_OUTPUT_SIZE};

#[derive(Debug, Clone)]
pub struct RunContext {
    pub session_id: String,
    pub workspace_root: String,
    pub cwd: String,
    pub permission_mode: Option<String>,
    pub turn_id: Option<String>,
    pub call_id: Option<String>,
}

pub use qaqh_config_schema::hooks::event::RESERVED_ENV_KEYS;

#[derive(Debug)]
pub enum RunnerOutcome {

    Completed {
        exit_code: i32,
        stdout: String,
        stderr_first_line: Option<String>,
    },
    TimedOut,
    SpawnFailed(String),

    HttpRejected(u16, String),
}

impl RunnerOutcome {

    pub fn is_gate_exit(&self) -> bool {
        matches!(self, Self::Completed { exit_code, .. } if *exit_code == GATE_EXIT_CODE)
    }

    pub fn succeeded(&self) -> bool {
        matches!(self, Self::Completed { exit_code, .. } if *exit_code == 0)
    }

    pub fn summary(&self) -> Option<String> {
        match self {
            Self::Completed {
                stdout,
                stderr_first_line,
                ..
            } => stderr_first_line
                .clone()
                .or_else(|| trimmed_non_empty(stdout)),
            Self::TimedOut => Some("hook timed out".to_string()),
            Self::SpawnFailed(error) => Some(error.clone()),
            Self::HttpRejected(status, body) => Some(format!("http {status}: {body}")),
        }
    }
}

fn trimmed_non_empty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub async fn run_handler(
    entry: &crate::hooks::discovery::HookEntry,
    envelope: &HookEventEnvelope,
    ctx: &RunContext,
    timeout_secs: u64,
) -> RunnerOutcome {
    match entry.handler_kind {
        HandlerKind::Command => run_command(entry, envelope, ctx, timeout_secs).await,
        HandlerKind::Http => run_http(entry, envelope, timeout_secs).await,
    }
}

async fn run_command(
    entry: &crate::hooks::discovery::HookEntry,
    envelope: &HookEventEnvelope,
    ctx: &RunContext,
    timeout_secs: u64,
) -> RunnerOutcome {
    let command = entry.handler.command.as_deref().unwrap_or_default();
    let mut cmd = build_command(command, &entry.source_dir);
    cmd.envs(user_env(&entry.handler.env))
        .envs(reserved_env(entry, envelope, ctx))
        .current_dir(&entry.source_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let payload = envelope.to_hook_json().to_string();
    let mut child = match cmd.kill_on_drop(true).spawn() {
        Ok(child) => child,
        Err(error) => return RunnerOutcome::SpawnFailed(format!("spawn `{command}`: {error}")),
    };

    let mut stdin = child.stdin.take().expect("stdin piped");
    let write_result = stdin.write_all(payload.as_bytes()).await;
    drop(stdin);
    if let Err(error) = write_result {
        log::warn!("[hooks] {} stdin write: {error}", entry.name);
    }

    // 有界读取：MAX_OUTPUT_SIZE 是硬预算，超限即丢弃余量并标记超限，
    // 防止失控 hook 在超时窗口内把内存打爆（原 wait_with_output 无上界）。
    const READ_BUDGET: usize = MAX_OUTPUT_SIZE + 1;
    let collected = tokio::time::timeout(
        std::time::Duration::from_secs(timeout_secs),
        collect_output(child, READ_BUDGET),
    )
    .await;

    match collected {
        // 超时：collect_output 持有 child，仅在其 Drop（kill_on_drop）时兜底终止；
        // future 被 drop 即杀进程并回收。
        Err(_elapsed) => RunnerOutcome::TimedOut,
        Ok(Err(error)) => RunnerOutcome::SpawnFailed(format!("wait `{command}`: {error}")),
        Ok(Ok(output)) => {
            if output.stdout_overflow || output.stderr_overflow {
                log::warn!(
                    "[hooks] {} output exceeded {READ_BUDGET} bytes; excess dropped",
                    entry.name
                );
            }
            let stdout = clip_output(&String::from_utf8_lossy(&output.stdout));
            let stderr = String::from_utf8_lossy(&output.stderr);
            RunnerOutcome::Completed {
                exit_code: output.status.code().unwrap_or(-1),
                stdout,
                stderr_first_line: stderr
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .map(|line| line.chars().take(200).collect()),
            }
        }
    }
}

/// 有界收集：`budget` 字节处截断；截断后保持读取但丢弃字节直到进程退出，
/// 避免截断端 close 管道令子进程 EPIPE 提前死掉、退出码失真。
/// Future 被 drop（超时）时 kill_on_drop 终止子进程并回收。
struct CollectedOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stdout_overflow: bool,
    stderr: Vec<u8>,
    stderr_overflow: bool,
}

async fn collect_output(
    mut child: tokio::process::Child,
    budget: usize,
) -> std::io::Result<CollectedOutput> {
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    let (status_result, (stdout, stdout_overflow), (stderr, stderr_overflow)) = tokio::join!(
        child.wait(),
        read_bounded(stdout.as_mut(), budget),
        read_bounded(stderr.as_mut(), budget)
    );
    Ok(CollectedOutput {
        status: status_result?,
        stdout,
        stdout_overflow,
        stderr,
        stderr_overflow,
    })
}

/// 有界读取单一管道流：`budget` 字节处截断收集，余量继续读但丢弃。
async fn read_bounded<R: tokio::io::AsyncRead + Unpin>(
    stream: Option<&mut R>,
    budget: usize,
) -> (Vec<u8>, bool) {
    use tokio::io::AsyncReadExt;

    let mut collected = Vec::with_capacity(budget.min(64 * 1024));
    let mut overflow = false;
    let Some(stream) = stream else {
        return (collected, overflow);
    };
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if collected.len() < budget {
                    let take = (budget - collected.len()).min(n);
                    collected.extend_from_slice(&chunk[..take]);
                } else {
                    overflow = true;
                }
            }
        }
    }
    (collected, overflow)
}

async fn run_http(
    entry: &crate::hooks::discovery::HookEntry,
    envelope: &HookEventEnvelope,
    timeout_secs: u64,
) -> RunnerOutcome {
    let url = entry.handler.url.clone().unwrap_or_default();
    // 进程级复用：连接池与 TLS 握手只付一次；per-call Client 每次 HTTP hook
    // 都重建连接器（审计 2.4）。池本身有 idle 连接回收，无泄漏面。
    static HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = HTTP.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(timeout_secs))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    });
    let response = match client
        .post(&url)
        .json(&envelope.to_hook_json())
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => return RunnerOutcome::SpawnFailed(format!("http post {url}: {error}")),
    };
    let status = response.status().as_u16();
    let body = response
        .text()
        .await
        .map(|text| clip_output(&text))
        .unwrap_or_default();
    if (200..300).contains(&status) {
        RunnerOutcome::Completed {
            exit_code: 0,
            stdout: body,
            stderr_first_line: None,
        }
    } else {
        RunnerOutcome::HttpRejected(status, body)
    }
}

const SHELL_METACHARS: &[char] = &[
    '|', '&', ';', '<', '>', '$', '`', '\\', '"', '\'', '*', '?', '[', ']', '#', '~', '(', ')',
    '{', '}', '!', '\n', ' ',
];

fn build_command(command: &str, source_dir: &Path) -> tokio::process::Command {
    let needs_shell = command.chars().any(|c| SHELL_METACHARS.contains(&c));
    if needs_shell {
        #[cfg(windows)]
        {
            let mut cmd = tokio::process::Command::new("cmd.exe");
            cmd.arg("/S").arg("/C").arg(command);
            cmd
        }
        #[cfg(not(windows))]
        {
            let mut cmd = tokio::process::Command::new("sh");
            cmd.arg("-c").arg(command);
            cmd
        }
    } else {
        let resolved = source_dir.join(command);
        tokio::process::Command::new(resolved)
    }
}

fn user_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    env.iter()
        .filter(|(key, _)| {
            let reserved = RESERVED_ENV_KEYS.contains(&key.as_str());
            if reserved {
                log::warn!("[hooks] env `{key}` is reserved; value ignored");
            }
            !reserved
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn reserved_env(
    entry: &crate::hooks::discovery::HookEntry,
    envelope: &HookEventEnvelope,
    ctx: &RunContext,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("QQH_HOOK_EVENT".to_string(), envelope.hook_event_name.key().to_string());
    env.insert("QQH_HOOK_NAME".to_string(), entry.name.clone());
    env.insert("QQH_SESSION_ID".to_string(), ctx.session_id.clone());
    env.insert("QQH_WORKSPACE_ROOT".to_string(), ctx.workspace_root.clone());

    env.insert("CLAUDE_PROJECT_DIR".to_string(), ctx.workspace_root.clone());
    if let Some(turn_id) = &ctx.turn_id {
        env.insert("QQH_HOOK_TURN_ID".to_string(), turn_id.clone());
    }
    if let Some(call_id) = &ctx.call_id {
        env.insert("QQH_HOOK_CALL_ID".to_string(), call_id.clone());
    }
    env
}

fn clip_output(text: &str) -> String {
    if text.len() <= MAX_OUTPUT_SIZE {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(MAX_OUTPUT_SIZE).collect();
    clipped.push_str("\n[qaqh-hooks: output truncated]");
    clipped
}

#[derive(Debug, Clone, Default)]
pub struct DecisionJson {
    pub decision: Option<String>,
    pub reason: Option<String>,
    pub updated_input: Option<serde_json::Value>,
    pub additional_context: Option<String>,
    pub updated_tool_output: Option<String>,
}

impl DecisionJson {
    pub fn parse(stdout: &str) -> Option<Self> {
        let trimmed = stdout.trim();
        if trimmed.is_empty() || !trimmed.starts_with('{') {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
        Some(Self {
            decision: value.get("decision").and_then(|v| v.as_str()).map(str::to_string),
            reason: value.get("reason").and_then(|v| v.as_str()).map(str::to_string),
            updated_input: value.get("updatedInput").cloned().or_else(|| {
                value.get("updated_input").cloned()
            }),
            additional_context: value
                .get("additionalContext")
                .or_else(|| value.get("additional_context"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            updated_tool_output: value
                .get("updatedToolOutput")
                .or_else(|| value.get("updated_tool_output"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decision_json_parses_both_casings() {
        let parsed = DecisionJson::parse(&json!({
            "decision": "deny", "reason": "no rm", "updatedInput": {"a": 1}
        }).to_string()).unwrap();
        assert_eq!(parsed.decision.as_deref(), Some("deny"));
        assert_eq!(parsed.reason.as_deref(), Some("no rm"));
        assert!(parsed.updated_input.is_some());

        let snake = DecisionJson::parse(&json!({
            "decision": "allow", "updated_input": {"b": 2}, "additional_context": "hi"
        }).to_string()).unwrap();
        assert!(snake.updated_input.is_some());
        assert_eq!(snake.additional_context.as_deref(), Some("hi"));
    }

    #[test]
    fn decision_json_ignores_non_json() {
        assert!(DecisionJson::parse("").is_none());
        assert!(DecisionJson::parse("plain text").is_none());
        assert!(DecisionJson::parse("[1,2]").is_none());
    }

    #[test]
    fn user_env_drops_reserved_keys() {
        let mut env = BTreeMap::new();
        env.insert("QQH_SESSION_ID".to_string(), "spoof".to_string());
        env.insert("MY_VAR".to_string(), "ok".to_string());
        let filtered = user_env(&env);
        assert!(!filtered.contains_key("QQH_SESSION_ID"));
        assert_eq!(filtered.get("MY_VAR").map(String::as_str), Some("ok"));
    }
}
