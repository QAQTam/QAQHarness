use std::collections::HashMap;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use qaqh_subagent::{ListedAgent, ListedAgentResidency, ListedAgentStatus};

use crate::team::{MemberIdentity, MemberRouter};
use crate::quota_ledger::{
    QuotaKind, QuotaLedger, QuotaLimits, QuotaReservation, ReleaseReason,
};

static SYSTEM_PATH: OnceLock<String> = OnceLock::new();

pub fn cache_system_path() {

    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut path = std::env::var("PATH").unwrap_or_default();
    #[cfg(target_os = "windows")]
    for key in [
        r"HKCU\Environment",
        r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
    ] {
        let mut command = background_command("reg");
        command.args(["query", key, "/v", "Path"]);
        if let Some(output) = probe_output(command, PROBE_TIMEOUT) {
            let text = String::from_utf8_lossy(&output.stdout);
            if let Some(value) = text
                .lines()
                .find(|line| line.contains("REG_"))
                .and_then(|line| {
                    line.split_once("REG_EXPAND_SZ")
                        .or_else(|| line.split_once("REG_SZ"))
                })
                .map(|(_, value)| value.trim())
            {
                for segment in value.split(';').filter(|value| !value.is_empty()) {
                    if !path
                        .split(';')
                        .any(|current| current.eq_ignore_ascii_case(segment))
                    {
                        if !path.is_empty() {
                            path.push(';')
                        }
                        path.push_str(segment)
                    }
                }
            }
        }
    }
    let _ = SYSTEM_PATH.set(path.clone());

    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("PATH", path);
    }
}

pub fn detect_shell() {
    #[cfg(feature = "local-exec")]
    {
        let shell = qaqh_tools::workspace::bootstrap_exec_shell();
        log::info!("[runtime] exec shell bootstrap: {shell}");
    }
    #[cfg(not(feature = "local-exec"))]
    log::info!("[runtime] exec shell bootstrap skipped (local-exec disabled)");
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

const PROBE_BUDGET: Duration = Duration::from_secs(6);

const PROBE_POLL: Duration = Duration::from_millis(10);

pub fn detect_os_info() {
    #[cfg(target_os = "windows")]
    let info = {
        let mut command = background_command("cmd");
        command.args(["/d", "/c", "ver"]);
        probe_output(command, PROBE_TIMEOUT)
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| format!("windows {}", std::env::consts::ARCH))
    };
    #[cfg(not(target_os = "windows"))]
    let info = {
        let mut command = Command::new("uname");
        command.arg("-a");
        probe_output(command, PROBE_TIMEOUT)
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| format!("{} {}", std::env::consts::OS, std::env::consts::ARCH))
    };
    let _ = crate::agent::prompt::OS_INFO.set(info);

    let tool_probes: [(&[&str], &[&str]); 6] = [
        (&["git"], &["--version"]),
        (&["cargo"], &["--version"]),
        (&["node"], &["--version"]),
        (&["python", "python3"], &["--version"]),
        (&["rustc"], &["--version"]),
        (&["pnpm"], &["--version"]),
    ];
    let budget = Instant::now() + PROBE_BUDGET;
    let mut tools = Vec::new();
    'probes: for (programs, args) in tool_probes {
        for program in programs {
            let mut command = background_command(program);
            command.args(args);
            if let Some(output) = probe_output(command, PROBE_TIMEOUT) {
                let value = if output.stdout.is_empty() {
                    &output.stderr
                } else {
                    &output.stdout
                };
                let value = String::from_utf8_lossy(value).trim().to_string();
                if !value.is_empty() {
                    tools.push(format_probe_value(program, &value));
                    break;
                }
            }
            if Instant::now() >= budget {
                log::warn!(
                    "[runtime] 工具探测超出 {PROBE_BUDGET:?} 总预算，放弃剩余探测（已得 {} 项）",
                    tools.len()
                );
                break 'probes;
            }
        }
    }
    let _ = crate::agent::prompt::TOOLS_INFO.set(tools.join(", "));
}

fn format_probe_value(program: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let base = program.trim_end_matches(|ch: char| ch.is_ascii_digit());
    if !base.is_empty() && lower.starts_with(base) {
        trimmed.to_string()
    } else {
        format!("{program} {trimmed}")
    }
}

fn probe_output(mut command: Command, timeout: Duration) -> Option<Output> {
    let deadline = Instant::now() + timeout;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let stdout_rx = drain(child.stdout.take());
    let stderr_rx = drain(child.stderr.take());

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    log::warn!(
                        "[runtime] 探测命令超时（{timeout:?}），已终止并跳过：{:?}",
                        command.get_program()
                    );
                    return None;
                }
                // ALLOW-POLL: std::process::Child 无带超时的 wait，try_wait 是跨平台唯一无 unsafe 的退出探测
                std::thread::sleep(PROBE_POLL);
            }
            Err(_) => return None,
        }
    };

    let left = deadline.saturating_duration_since(Instant::now());
    Some(Output {
        status,
        stdout: stdout_rx.recv_timeout(left).unwrap_or_default(),
        stderr: stderr_rx.recv_timeout(left).unwrap_or_default(),
    })
}

fn drain<R: std::io::Read + Send + 'static>(
    reader: Option<R>,
) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(mut reader) = reader {
        let _ = std::thread::Builder::new()
            .name("qaqh-probe-io".to_string())
            .spawn(move || {
                let mut buf = Vec::new();
                let _ = reader.read_to_end(&mut buf);
                let _ = tx.send(buf);
            });
    }
    rx
}

fn background_command(program: &str) -> Command {

    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut command = Command::new(program);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

pub struct AgentInstance {
    pub(crate) session_id: String,
    pub(crate) loop_: Arc<crate::session_loop::SessionLoop>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnedSubagentInfo {
    pub child_session_id: String,
    pub team_id: String,
    pub member_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SubagentSpawnOptions<'a> {
    pub(crate) tools: &'a [String],

    pub(crate) selection: Option<&'a qaqh_config_schema::provider::ModelSelection>,

    pub(crate) workspace: Option<&'a str>,
    pub(crate) ephemeral: bool,

    pub(crate) fork: bool,
    pub(crate) interaction_policy: qaqh_protocol::InteractionPolicy,
}

impl AgentRegistry {

    pub fn is_loaded(&self, session_id: &str) -> bool {
        self.instances.contains_key(session_id)
    }

    pub fn is_tool_surface_frozen(&self, session_id: &str) -> bool {
        self.instances
            .get(session_id)
            .is_some_and(|instance| instance.loop_.is_tool_surface_frozen())
    }
}

pub struct AgentRegistry {

    pub(crate) root: String,
    pub(crate) instances: HashMap<String, AgentInstance>,

    pub(crate) owners: Arc<qaqh_session::owner::OwnerDirectory>,

    pub(crate) exec_sessions: Arc<crate::ExecSessionManager>,

    pub(crate) trusted_folders: Arc<qaqh_tools::workspace::TrustedFolderStore>,

    pub(crate) directory:
        std::sync::OnceLock<std::sync::Arc<crate::actors::directory::RootDirectory>>,

    shutting_down: bool,

    pub(crate) teams: MemberRouter,

    pub(crate) residency: HashMap<String, ListedAgentResidency>,

    pub(crate) quota_ledgers: HashMap<String, QuotaLedger>,
    quota_limits: QuotaLimits,

    message_in_flight_per_pair: u64,

    message_outbound_per_sender: u64,

    outbound_attempts: HashMap<String, HashMap<String, u64>>,

    terminal_router: Option<crate::session_loop::TurnTerminalPort>,

    tool_hosts: Option<std::sync::Arc<crate::tool_hosts::SessionToolHosts>>,
}

impl AgentRegistry {

    pub fn new(owners: Arc<qaqh_session::owner::OwnerDirectory>) -> Self {
        Self::new_for_tree(
            String::new(),
            owners,
            Arc::new(crate::ExecSessionManager::new()),
            Arc::new(qaqh_tools::workspace::TrustedFolderStore::load_default()),
            None,
        )
    }

    pub(crate) fn new_for_tree(
        root: String,
        owners: Arc<qaqh_session::owner::OwnerDirectory>,
        exec_sessions: Arc<crate::ExecSessionManager>,
        trusted_folders: Arc<qaqh_tools::workspace::TrustedFolderStore>,
        tool_hosts: Option<std::sync::Arc<crate::tool_hosts::SessionToolHosts>>,
    ) -> Self {
        Self {
            root,
            instances: HashMap::new(),
            owners,
            exec_sessions,
            trusted_folders,
            directory: std::sync::OnceLock::new(),
            shutting_down: false,
            teams: MemberRouter::default(),
            residency: HashMap::new(),
            quota_ledgers: HashMap::new(),
            quota_limits: QuotaLimits::unlimited(),
            message_in_flight_per_pair: 16,
            message_outbound_per_sender: 1024,
            outbound_attempts: HashMap::new(),
            terminal_router: None,
            tool_hosts,
        }
    }

    pub fn exec_sessions(&self) -> Arc<crate::ExecSessionManager> {
        Arc::clone(&self.exec_sessions)
    }

    pub(crate) fn set_directory(&mut self, directory: std::sync::Arc<crate::actors::directory::RootDirectory>) {
        let _ = self.directory.set(directory);
    }

    pub(crate) fn owns_tree_of(&self, session_id: &str) -> bool {
        if self.root.is_empty() {
            return true;
        }
        if session_id == self.root {
            return true;
        }
        self.tree_root_of(session_id)
            .is_some_and(|root| root == self.root)
    }

    pub(crate) fn tree_root_of(&self, session_id: &str) -> Option<String> {
        let mut current = session_id.to_string();
        let mut seen = std::collections::HashSet::new();
        while seen.insert(current.clone()) {
            let parent = self
                .owners
                .session_parent(&current)
                .ok()
                .flatten();
            match parent {
                Some(parent) => current = parent,
                None => return Some(current),
            }
        }
        None
    }

    pub fn set_terminal_router(
        &mut self,
        router: Option<crate::session_loop::TurnTerminalPort>,
    ) {
        self.terminal_router = router;
    }

}

mod goal;
pub(crate) mod handoff_fork;
mod lifecycle;
mod messaging;
mod queries;
pub(crate) mod spawn;

pub(crate) use messaging::map_truncate_error;

impl AgentInstance {
    fn shutdown(self) {
        self.loop_.abandon();
    }
}

pub(crate) fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
