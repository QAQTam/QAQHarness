use std::collections::HashMap;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::error::{QaqhError, QaqhResult};
pub(crate) use crate::agent_catalog::AgentMetadata;
use qaqh_core_vocab::AgentPath;
use qaqh_subagent::{ListedAgent, ListedAgentResidency, ListedAgentStatus};

use crate::agent_catalog::AgentCatalog;
use crate::subagent_supervisor::SubagentSupervisor;
use qaqh_agent_runtime::quota_ledger::{
    QuotaKind, QuotaLedger, QuotaLimits, QuotaReservation, ReleaseReason,
};

static SYSTEM_PATH: OnceLock<String> = OnceLock::new();

pub fn cache_system_path() {
    // `mut` 只被下方 Windows 注册表探测分支消费（非 Windows 编译只读）。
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
    // SAFETY: 只在进程启动期（单线程初始化窗口）改写 PATH，此刻尚无并发
    // 线程读取环境变量；此后本函数幂等返回，不再写入。
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("PATH", path);
    }
}

/// 启动期壳探测（exec 的可用性口径与实际派生同源）。幂等，可重复调用。
pub fn detect_shell() {
    let shell = qaqh_workspace::bootstrap_exec_shell();
    log::info!("[runtime] exec shell bootstrap: {shell}");
}

/// 探测型命令的单次超时上界。
///
/// `--version` / `uname` 这类探测本该毫秒级返回，2s 已是极大宽限。
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// 整份工具快照（6 次探测）的总预算；超出即停止探测、用已有结果降级。
///
/// 探测结果只喂给提示词里的工具快照（`qaqh_agent_runtime::agent::prompt::TOOLS_INFO`），
/// **不值得为它拖慢启动**——何况它跑在 daemon 开始服务之前。
const PROBE_BUDGET: Duration = Duration::from_secs(6);

/// 等子进程退出时的轮询间隔。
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
    let _ = qaqh_agent_runtime::agent::prompt::OS_INFO.set(info);
    // Toolchain snapshot. Each probe lists candidate program names tried in
    // order (first success wins): e.g. Windows ships `python` while most
    // Linux distros only provide `python3`.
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
                    tools.push(value);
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
    let _ = qaqh_agent_runtime::agent::prompt::TOOLS_INFO.set(tools.join(", "));
}

/// 跑一个探测型命令并取回输出，**带超时**。
///
/// 为什么不能用 `Command::output()`：它的契约是「等子进程退出 **且** 把
/// stdout/stderr 管道读到 EOF」。只要有任何后代进程继承并持有管道的写端，
/// EOF 就永不出现——**即便被探测的程序本身早已退出**。把它放在 daemon 开始
/// 服务**之前**的同步路径上，就得到一个不报错、不退出、无日志的永久挂起
/// （BUG-2026-09-15-02）。
///
/// 这里三重设防：stdin 接空设备（不再有交互等待）、等退出用轮询限时、读管道
/// 另起线程且同样限时。任一环节超时即 `kill` 并回收子进程、返回 `None`——
/// **探测失败必须降级，不得阻塞启动**。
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
                    let _ = child.wait(); // 回收，避免僵尸
                    log::warn!(
                        "[runtime] 探测命令超时（{timeout:?}），已终止并跳过：{:?}",
                        command.get_program()
                    );
                    return None;
                }
                std::thread::sleep(PROBE_POLL);
            }
            Err(_) => return None,
        }
    };

    // 子进程已退出 **≠** 管道已到 EOF：后代可能仍持有写端（同一失败模式在
    // `qaqh-workspace/src/process_registry.rs:354` 已有认知）。故这里同样限时，
    // 拿多少算多少——绝不回到无限等待。
    let left = deadline.saturating_duration_since(Instant::now());
    Some(Output {
        status,
        stdout: stdout_rx.recv_timeout(left).unwrap_or_default(),
        stderr: stderr_rx.recv_timeout(left).unwrap_or_default(),
    })
}

/// 另起线程把 `reader` 读干，结果经 channel 回传。
///
/// 读取必须离开主线程：`read_to_end` 会一直阻塞到 EOF，而 EOF 正是此处不可信
/// 的东西。读线程可能永远收不到 EOF（后代持有写端），但它只是**有界**地泄漏
/// 一个线程，而主线程的等待是限时的。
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
    // `mut` 只被 Windows 的 CREATE_NO_WINDOW 调整消费（非 Windows 编译只读）。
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
    pub(crate) loop_: Arc<qaqh_agent_runtime::session_loop::SessionLoop>,
}

/// Logical identity allocated for a newly spawned subagent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnedSubagentInfo {
    pub child_session_id: String,
    pub parent_agent_path: AgentPath,
    pub child_agent_path: AgentPath,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SubagentSpawnOptions<'a> {
    pub(crate) tools: &'a [String],
    /// 显式 provider+model 选择；`None` = 子会话行继承父会话行的选择。
    /// 端点/密钥/max_tokens 一律由目录 + 会话行解析，不存在裸参数覆盖链。
    pub(crate) selection: Option<&'a qaqh_types::ModelSelection>,
    /// Workspace the caller explicitly requested for the child session.
    /// `None` = inherit the parent workspace / default session root.
    pub(crate) workspace: Option<&'a str>,
    pub(crate) ephemeral: bool,
    /// ADR-0014 切片G：真 fork —— 以父会话已完成回合前缀种子化子日志。
    /// false = fresh（子级不见父历史）。wire subagent.spawn 恒 false（冻结
    /// 命令不加字段）；fork 经 spawn_subagent 工具的 mode 参数进入。
    pub(crate) fork: bool,
}

impl AgentRegistry {
    /// ADR-0033:花名册 residency 诚实化——实例在场即 Loaded(含子会话)。

    pub fn is_loaded(&self, session_id: &str) -> bool {
        self.instances.contains_key(session_id)
    }

    /// v4.9 首回合工具面冻结状态查询（供 `QaqhService` 在改工具配置 RPC 前截断）。
    pub fn is_tool_surface_frozen(&self, session_id: &str) -> bool {
        self.instances
            .get(session_id)
            .is_some_and(|instance| instance.loop_.is_tool_surface_frozen())
    }
}

pub struct AgentRegistry {
    /// 本树根会话 id（Per-Root Actor 模型 v4.10 P5-3：一树一注册表；
    /// 空 = 独立注册表（单测/standalone），血缘守卫按「全部视为本树」放行）。
    pub(crate) root: String,
    pub(crate) instances: HashMap<String, AgentInstance>,
    /// 会话 owner 目录:每会话业务顺序与工具生命周期的落点。
    pub(crate) owners: Arc<qaqh_session::owner::OwnerDirectory>,
    /// v4.10 P5-3：exec 会话管理器上移 RootDirectory（跨树共享单例），
    /// 本字段是同一 Arc 的树内视图（spawn 装配消费）。
    pub(crate) exec_sessions: Arc<qaqh_agent_runtime::ExecSessionManager>,
    /// v4.10 P5-3：显式信任目录库（RootDirectory 持有权威实例；装配期
    /// `ToolPolicySnapshot.trusted_dirs` 取本库快照）。
    pub(crate) trusted_folders: Arc<qaqh_workspace::TrustedFolderStore>,
    /// Per-Root Actor：回指目录（跨树 ensure/投递的窄通道；Arc 环与旧
    /// terminal_router→service 环同律，进程生命周期单例，可接受）。
    pub(crate) directory:
        std::sync::OnceLock<std::sync::Arc<crate::actors::directory::RootDirectory>>,
    /// daemon 正在关闭：worker 退出是预期的，禁止自动重生。
    shutting_down: bool,
    /// P2-5：daemon 级 parent/child edge 与 unload 顺序状态机。
    pub(crate) supervisor: SubagentSupervisor,
    /// Subagent V2：逻辑 agent metadata；worker handle 仍由 `instances` 管理。
    pub(crate) agent_catalog: AgentCatalog,
    /// Explicit residency state for logical agents. Kept separate from
    /// `instances` so `list_agents` reads lifecycle state rather than guessing
    /// from the worker table.
    pub(crate) residency: HashMap<String, ListedAgentResidency>,
    /// P2-7：root session tree 的 durable quota owner。
    pub(crate) quota_ledgers: HashMap<String, QuotaLedger>,
    quota_limits: QuotaLimits,
    /// Subagent V2：agent 树最大深度（`/root` 的 depth 为 0）。
    ///
    /// ADR-0018：内核常量，默认 1 = 只允许 `root -> child`，不再经配置面
    /// 覆盖（测试/运维钩子 `set_max_depth` 保留）。拓扑本身（`AgentPath` 的
    /// parent/child/is_descendant_of）支持任意深度，这个值只是策略闸门。
    max_depth: usize,
    /// Subagent V2：同一 sender-target 的 queued message 上限。0 = unlimited。
    message_in_flight_per_pair: u64,
    /// Subagent V2：单个 sender 的累计 outbound attempt 上限。0 = unlimited。
    message_outbound_per_sender: u64,
    /// Runtime-only outbound attempt counters: root -> author path -> count.
    /// 消息配额是安全阀，不要求跨 daemon 重启持久化。
    outbound_attempts: HashMap<String, HashMap<String, u64>>,
    /// ADR-0014：回合终态通知路由（service init 注入）。loop 报告终态 →
    /// registry 判定血缘回传；取代 per-child collector 线程与独立结果面。
    terminal_router: Option<qaqh_agent_runtime::session_loop::TurnTerminalPort>,
    /// ADR-0014：spawn 名缓存（child id → name），首次子会话投影时懒加载。
    spawn_names: Option<std::collections::HashMap<String, String>>,
    /// v4.5 P2-1b：会话工具面宿主束（service init 注入一次；取代 daemon
    /// 装配期的 5 个进程级 `install_*_host` 全局槽）。未注入即无法
    /// `spawn_session_inprocess`——fail-closed，不降级。
    tool_hosts: Option<std::sync::Arc<crate::tool_hosts::SessionToolHosts>>,
}

impl AgentRegistry {
    /// 单测/standalone 构造：自建 exec 管理器、默认信任库、无宿主束（spawn
    /// 仍 fail-closed）、血缘守卫按「全部视为本树」放行（root 为空）。
    pub fn new(owners: Arc<qaqh_session::owner::OwnerDirectory>) -> Self {
        Self::new_for_tree(
            String::new(),
            owners,
            Arc::new(qaqh_agent_runtime::ExecSessionManager::new()),
            Arc::new(qaqh_workspace::TrustedFolderStore::load_default()),
            None,
        )
    }

    /// v4.10 P5-3：树注册表构造（RootDirectory::ensure_tree 专用）。
    /// exec 管理器与信任库由目录持有权威实例，这里只收同一 Arc。
    pub(crate) fn new_for_tree(
        root: String,
        owners: Arc<qaqh_session::owner::OwnerDirectory>,
        exec_sessions: Arc<qaqh_agent_runtime::ExecSessionManager>,
        trusted_folders: Arc<qaqh_workspace::TrustedFolderStore>,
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
            supervisor: SubagentSupervisor::default(),
            agent_catalog: AgentCatalog::default(),
            residency: HashMap::new(),
            quota_ledgers: HashMap::new(),
            quota_limits: QuotaLimits::unlimited(),
            max_depth: 1,
            message_in_flight_per_pair: 16,
            message_outbound_per_sender: 1024,
            outbound_attempts: HashMap::new(),
            terminal_router: None,
            spawn_names: None,
            tool_hosts,
        }
    }

    pub fn exec_sessions(&self) -> Arc<qaqh_agent_runtime::ExecSessionManager> {
        Arc::clone(&self.exec_sessions)
    }

    /// v4.10 P5-3：目录回指注入（ensure_tree 建树时调用一次）。
    pub(crate) fn set_directory(&mut self, directory: std::sync::Arc<crate::actors::directory::RootDirectory>) {
        let _ = self.directory.set(directory);
    }

    /// v4.10 P5-3：血缘守卫——`session_id` 是否归属本树。独立注册表
    /// （root 为空，单测）对所有会话放行；树注册表按 DB 血缘走根判定。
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

    /// 沿 DB 血缘把 `session_id` 走到根（环防护；读失败按未知处理）。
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

    /// 树感知装载：目标属于本树 → 直接 get_or_spawn；跨树（handoff 后继
    /// 是新根）→ 经目录投递 EnsureLoaded 到目标树的 Actor，绝不把别的树
    /// 的会话 spawn 进本注册表。
    pub(crate) fn ensure_loaded_in_tree(&mut self, session_id: &str) -> QaqhResult<()> {
        if self.owns_tree_of(session_id) {
            return self.get_or_spawn(session_id);
        }
        let directory = self
            .directory
            .get()
            .ok_or_else(|| QaqhError::message("cross-tree load requires the root directory"))?;
        directory
            .ensure_loaded(session_id)
            .map_err(QaqhError::message)
    }

    /// ADR-0014：注入终态回传路由（service init 调用一次）。
    pub fn set_terminal_router(
        &mut self,
        router: Option<qaqh_agent_runtime::session_loop::TurnTerminalPort>,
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

impl AgentInstance {
    fn shutdown(self) {
        self.loop_.abandon();
    }
}

/// Stable name for a command the thin actor does not implement. Returning an
/// error instead of `Ok(())` keeps entry acceptance from lying about execution.
fn ringing_command_name(command: &qaqh_ringing::RingingCommand) -> &'static str {
    command.name()
}

/// Millisecond wall clock for logical agent registration.
pub(crate) fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or_default()
}

/// Broadcast 命令 id（时间戳十六进制，语义同 service.rs 的 `command_id`）。
pub(crate) fn broadcast_command_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("bcast-{nanos:x}")
}

#[cfg(test)]
mod tests;
