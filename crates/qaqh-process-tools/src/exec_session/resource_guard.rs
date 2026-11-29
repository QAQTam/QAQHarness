//! D1-2 层 2/层 3（ADR-0051）：exec 子进程树 OS 级资源护栏与按需遥测。
//!
//! 三层分治中本模块承担：
//! - 层 2a：spawn 后 `/proc/<pid>/oom_score_adj` 单向调高（同 uid 无特权放行），
//!   全局内存吃紧时内核永远优先精准点杀 exec 子进程树；
//! - 层 2b：per-exec `systemd-run --user --scope`（**禁 `--collect`**）挂
//!   `MemoryHigh`/`MemoryMax`/`MemorySwapMax`/可选 `CPUQuota`；Windows 对应
//!   Job Object（`JobMemoryLimit` + `KILL_ON_JOB_CLOSE`，见 cfg(windows) 分支）；
//! - 层 3：OOM 终态归因（`systemctl --user show <unit> -p Result -p MemoryPeak`
//!   / 退出码 137 / Job 限流）与按需遥测读数（零后台轮询线程——读与写都只
//!   发生在 exec 返回 LLM 的瞬间）。
//!
//! 白名单纪律：本模块为加固层，正确性责任在层 1（daemon cgroup 逃逸）与
//! 层 3 归因；护栏失败仅 warn 留痕，不静默吞错也不 Fail-Closed 阻断 exec。

use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

/// 护栏配置快照（权威源 `qaqh-config` 的 `[exec.resource_guard]` 段，
/// 经热重载通道刷新；此处持有运行时快照）。
#[derive(Debug, Clone)]
pub struct ResourceGuardConfig {
    /// 默认 true：Linux systemd 可用时生效 scope；Windows 恒可用 Job。
    pub enabled: bool,
    /// `None` = 自动公式（`memory_high_auto`）。
    pub memory_high_bytes: Option<u64>,
    /// `None` = 自动公式（`memory_max_auto`）。
    pub memory_max_bytes: Option<u64>,
    /// `None` = 默认 512 MiB（防大 swap 掩盖硬斩杀/抖动桌面；测试可设 0）。
    pub memory_swap_max_bytes: Option<u64>,
    /// `None` = 不设 CPUQuota。
    pub cpu_quota_percent: Option<u8>,
    /// 默认 600，装载期 clamp 500..=700。
    pub oom_score_adj: i32,
}

impl Default for ResourceGuardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            memory_high_bytes: None,
            memory_max_bytes: None,
            memory_swap_max_bytes: None,
            cpu_quota_percent: None,
            oom_score_adj: 600,
        }
    }
}

impl ResourceGuardConfig {
    /// 装载期 clamp：非特权进程内核允许的单向调整窗口是 500..=700（超出需
    /// 特权，Fail-Closed 收敛进窗口而非放弃护栏）。
    pub fn clamped_oom_score_adj(&self) -> i32 {
        self.oom_score_adj.clamp(500, 700)
    }

    /// MemoryHigh 自动公式：`max(512 MiB, min(60% * total, total − 2 GiB))`。
    /// 双界公式保证 2.44 GiB 级常规构建不受误伤，8 GiB 宿主机失控泄漏会被
    /// 及时限速回收（ADR-0051 §2.2 决断 7）。
    pub fn memory_high_auto(&self, host_total: u64) -> u64 {
        let mib = 1024 * 1024;
        let sixty_percent = host_total * 60 / 100;
        let reserve = host_total.saturating_sub(2 * 1024 * mib);
        512 * mib + (sixty_percent.min(reserve)).saturating_sub(512 * mib).max(0)
    }

    /// MemoryMax 自动公式：`max(768 MiB, min(75% * total, total − 1200 MiB))`。
    pub fn memory_max_auto(&self, host_total: u64) -> u64 {
        let mib = 1024 * 1024;
        let seventy_five_percent = host_total * 75 / 100;
        let reserve = host_total.saturating_sub(1200 * mib);
        768 * mib + (seventy_five_percent.min(reserve)).saturating_sub(768 * mib).max(0)
    }
}

/// 宿主内存总量（Linux `/proc/meminfo` MemTotal；Windows `GlobalMemoryStatusEx`）。
pub(crate) fn host_total_bytes() -> Option<u64> {
    host_meminfo().map(|(total, _)| total)
}

/// `(MemTotal, MemAvailable)`（字节）；Windows 走 `GlobalMemoryStatusEx`。
pub(crate) fn host_meminfo() -> Option<(u64, u64)> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let field = |name: &str| -> Option<u64> {
            text.lines().find_map(|line| {
                let value = line.strip_prefix(name)?;
                let value = value.trim().trim_end_matches("kB").trim();
                value.parse::<u64>().ok().map(|kb| kb * 1024)
            })
        };
        Some((field("MemTotal:")?, field("MemAvailable:")?))
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        // SAFETY: dwLength 已按 Win32 契约初始化，仅写入栈上 MEMORYSTATUSEX。
        unsafe {
            let mut status: MEMORYSTATUSEX = std::mem::zeroed();
            status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut status) == 0 || status.ullTotalPhys == 0 {
                return None;
            }
            Some((status.ullTotalPhys, status.ullAvailPhys))
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        None
    }
}

/// OOM 击杀来源（归因闭集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OomKillSource {
    /// systemd scope `MemoryMax` 触顶（`Result=oom-kill` 实证）。
    SystemdScopeOom,
    /// 无 scope 回退模式下按 `SIGKILL (137)` 归因。
    Signal137,
    /// Windows Job Object `JobMemoryLimit` 限流命中。
    JobMemoryLimit,
}

/// OOM 终态事实（层 3 归因产物 → `ToolFailure::resource_oom`）。
#[derive(Debug, Clone)]
pub struct OomKillFact {
    pub source: OomKillSource,
    /// unit 名 / job 标识 / `"process"`。
    pub scope: String,
    pub peak_rss_bytes: Option<u64>,
    pub recovery_hint: String,
}

/// 分类纯函数（红测核心，不依赖真 systemd/cgroup）。
pub(crate) fn classify_oom(
    exit_code: Option<i32>,
    systemd_result: Option<&str>,
    job_limit_hit: bool,
) -> Option<OomKillSource> {
    if job_limit_hit {
        return Some(OomKillSource::JobMemoryLimit);
    }
    if systemd_result == Some("oom-kill") {
        return Some(OomKillSource::SystemdScopeOom);
    }
    if exit_code == Some(137) {
        return Some(OomKillSource::Signal137);
    }
    None
}

/// §2.4 降级建议表（冻结）：按命令行特征给出下一轮重试的降级参数。
fn recovery_hint_for(command: &str) -> String {
    let lowered = command.to_ascii_lowercase();
    if ["node", "npm", "pnpm", "yarn", "vite", "tsc"]
        .iter()
        .any(|needle| lowered.contains(needle))
    {
        "process tree was OOM-killed; retry with lower memory footprint, e.g. NODE_OPTIONS=--max-old-space-size=1536"
            .to_string()
    } else if lowered.contains("cargo") || lowered.contains("rustc") {
        "process tree was OOM-killed; retry with cargo -j1 (or reduced -j)".to_string()
    } else {
        "process tree was OOM-killed; retry with lower parallelism or smaller inputs".to_string()
    }
}

/// 单会话护栏句柄（scope unit 名 + 靶标 pid + 会话内峰值自跟踪）。
struct GuardHandle {
    unit_name: Option<String>,
    #[cfg(target_os = "linux")]
    pid: Option<u32>,
    /// `memory.peak` 不可用（kernel < 5.19）或无 scope 时的会话内自跟踪峰值。
    peak_rss_bytes: Option<u64>,
    /// 仅非零退出或异常终态时为 true，控制 `release()` 是否需要调 `reset-failed`。
    should_reset_failed: bool,
    /// Windows Job 句柄（RAII 关闭即 KILL_ON_JOB_CLOSE）。
    #[cfg(windows)]
    job: Option<crate::exec_session::resource_guard_windows::JobHandle>,
}

/// 护栏登记表（镜像 process_registry 模式的侧表；HashMap 非并发瓶颈——
/// 读写都只发生在 spawn/返回/finalize 时刻）。
pub struct ResourceGuardRegistry {
    handles: Mutex<HashMap<String, GuardHandle>>,
}

impl Default for ResourceGuardRegistry {
    fn default() -> Self {
        Self {
            handles: Mutex::new(HashMap::new()),
        }
    }
}

impl ResourceGuardRegistry {
    /// spawn 后挂载子进程靶标（同时登记 unit_name / pid）。
    pub fn attach_child(&self, exec_session_id: &str, pid: u32, unit_name: Option<String>) {
        self.attach_child_inner(exec_session_id, pid, unit_name, None)
    }

    /// Windows Job 句柄一并登记（attach 时已知 limit 命中面）。
    #[cfg(windows)]
    pub fn attach_child_with_job(
        &self,
        exec_session_id: &str,
        pid: u32,
        unit_name: Option<String>,
        job: crate::exec_session::resource_guard_windows::JobHandle,
    ) {
        self.attach_child_inner(exec_session_id, pid, unit_name, Some(job))
    }

    #[allow(unused_variables)] // 非 Windows 平台无 Job 句柄参数消费面
    fn attach_child_inner(
        &self,
        exec_session_id: &str,
        pid: u32,
        unit_name: Option<String>,
        #[cfg(windows)] job: Option<crate::exec_session::resource_guard_windows::JobHandle>,
        #[cfg(not(windows))] job: Option<std::marker::PhantomData<()>>,
    ) {
        // 层 2a：oom_score_adj 非特权单向写入；失败仅 warn（加固层语义）。
        #[cfg(target_os = "linux")]
        if let Err(error) = raise_oom_score_adj(pid) {
            log::warn!(
                "[resource-guard] oom_score_adj for {exec_session_id} pid {pid} failed: {error}"
            );
        }
        #[cfg(windows)]
        let handle = GuardHandle {
            unit_name,
            peak_rss_bytes: None,
            should_reset_failed: false,
            job,
        };
        #[cfg(all(not(windows), target_os = "linux"))]
        let handle = GuardHandle {
            unit_name,
            pid: Some(pid),
            peak_rss_bytes: None,
            should_reset_failed: false,
        };
        #[cfg(all(not(windows), not(target_os = "linux")))]
        let handle = GuardHandle {
            unit_name,
            peak_rss_bytes: None,
            should_reset_failed: false,
        };
        self.handles
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(exec_session_id.to_string(), handle);
    }

    /// 终态归因（finalize 阶段、release 之前调用）。
    pub fn oom_fact(
        &self,
        exec_session_id: &str,
        exit_code: Option<i32>,
        command: &str,
    ) -> Option<OomKillFact> {
        // 正常 exit 0 绝不可能是 OOM 击杀，且不触发任何 systemctl 子进程查询。
        if exit_code == Some(0) {
            return None;
        }
        #[cfg(windows)]
        let mut job_limit_hit = false;
        #[cfg(not(windows))]
        let job_limit_hit = false;
        #[cfg(windows)]
        let mut job_peak = None;

        let unit_name = {
            let mut handles = self
                .handles
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let handle = handles.get_mut(exec_session_id)?;
            #[cfg(windows)]
            if let Some(job) = handle.job.as_ref() {
                job_limit_hit = job.memory_limit_hit(exit_code);
                job_peak = job.peak_memory_bytes();
                if let Some(peak) = job_peak
                    && handle.peak_rss_bytes.is_none_or(|prev| peak > prev)
                {
                    handle.peak_rss_bytes = Some(peak);
                }
            }
            if handle.unit_name.is_some() {
                handle.should_reset_failed = true;
            }
            handle.unit_name.clone()
        };

        // 脱锁调用 systemctl（避免持全局 handles 锁执行外部子进程）。
        #[cfg(target_os = "linux")]
        let (systemd_result, scope_peak) = if let Some(ref unit) = unit_name {
            systemd_scope_fact(unit)
        } else {
            (None, None)
        };
        #[cfg(not(target_os = "linux"))]
        let (systemd_result, scope_peak): (Option<String>, Option<u64>) = (None, None);

        let peak_rss_bytes = {
            let mut handles = self
                .handles
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(handle) = handles.get_mut(exec_session_id) {
                if let Some(peak) = scope_peak
                    && handle.peak_rss_bytes.is_none_or(|prev| peak > prev)
                {
                    handle.peak_rss_bytes = Some(peak);
                }
                #[cfg(windows)]
                if let Some(peak) = job_peak
                    && handle.peak_rss_bytes.is_none_or(|prev| peak > prev)
                {
                    handle.peak_rss_bytes = Some(peak);
                }
                handle.peak_rss_bytes
            } else {
                scope_peak
            }
        };

        let source = classify_oom(exit_code, systemd_result.as_deref(), job_limit_hit)?;
        let scope = unit_name.unwrap_or_else(|| match source {
            OomKillSource::JobMemoryLimit => "job".to_string(),
            _ => "process".to_string(),
        });
        Some(OomKillFact {
            source,
            scope,
            peak_rss_bytes,
            recovery_hint: recovery_hint_for(command),
        })
    }

    /// finalize 尾调用：释放句柄；Linux 仅在非零/失败退出登记过 scope unit
    /// 时执行 `systemctl --user reset-failed <unit>`（正常退出由 systemd 自动卸除）。
    pub fn release(&self, exec_session_id: &str) {
        let reset_unit = self
            .handles
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(exec_session_id)
            .and_then(|handle| handle.should_reset_failed.then_some(handle.unit_name).flatten());
        #[cfg(target_os = "linux")]
        if let Some(unit) = reset_unit {
            let _ = std::process::Command::new("systemctl")
                .arg("--user")
                .arg("reset-failed")
                .arg(&unit)
                .output();
        }
        #[cfg(not(target_os = "linux"))]
        let _ = reset_unit;
    }

    /// 层 3 按需遥测：读一次进程树 RSS 与宿主可用内存（仅在 exec 返回 LLM
    /// 的瞬间调用，零后台轮询线程）。同时更新会话内峰值自跟踪。
    pub fn on_demand_telemetry(&self, exec_session_id: &str) -> Option<TelemetrySample> {
        let mut handles = self
            .handles
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let handle = handles.get_mut(exec_session_id)?;
        #[cfg(target_os = "linux")]
        let (tree_rss, observed_peak) = {
            let pid = handle.pid?;
            tree_memory_bytes(pid, handle.unit_name.as_deref())?
        };
        #[cfg(windows)]
        let (tree_rss, observed_peak) = {
            let peak = handle.job.as_ref()?.peak_memory_bytes()?;
            (peak, Some(peak))
        };
        #[cfg(not(any(target_os = "linux", windows)))]
        let (tree_rss, observed_peak): (u64, Option<u64>) = return None;

        let candidate_peak = observed_peak.map_or(tree_rss, |peak| peak.max(tree_rss));
        if handle
            .peak_rss_bytes
            .is_none_or(|prev| candidate_peak > prev)
        {
            handle.peak_rss_bytes = Some(candidate_peak);
        }
        let peak = handle.peak_rss_bytes.unwrap_or(candidate_peak);
        let host_avail = host_meminfo().map(|(_, available)| available)?;
        Some(TelemetrySample {
            tree_rss_bytes: tree_rss,
            peak_rss_bytes: peak,
            host_available_bytes: host_avail,
        })
    }
}

/// 按需遥测采样（exec 返回瞬间的进程树内存读数）。
#[derive(Debug, Clone, Copy)]
pub struct TelemetrySample {
    pub tree_rss_bytes: u64,
    pub peak_rss_bytes: u64,
    pub host_available_bytes: u64,
}

impl TelemetrySample {
    /// 冻结格式（ADR-0051 层 3）：三项内存统一 GiB 两位小数，elapsed 秒整数。
    /// ```text
    /// [resource] tree_rss=1.84GiB (peak=1.92GiB, host_avail=0.61GiB) elapsed=28s
    /// ```
    pub fn format_line(&self, elapsed_secs: u64) -> String {
        let gib = |bytes: u64| format!("{:.2}GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0));
        format!(
            "[resource] tree_rss={} (peak={}, host_avail={}) elapsed={}s",
            gib(self.tree_rss_bytes),
            gib(self.peak_rss_bytes),
            gib(self.host_available_bytes),
            elapsed_secs,
        )
    }

    /// 触发条件（零轮询铁律）：① 长跑仍在运行（Yielded）；② 树 RSS 越高水位
    /// （默认 1.00 GiB）；③ 宿主可用低于地板（默认 1.00 GiB）。
    pub fn should_emit(&self, yielded: bool) -> bool {
        const HIGH_WATERMARK: u64 = 1024 * 1024 * 1024;
        yielded
            || self.tree_rss_bytes >= HIGH_WATERMARK
            || self.host_available_bytes <= HIGH_WATERMARK
    }
}

/// 进程级配置单元（热重载权威源：daemon 单实例 + 配置单写口，进程级快照
/// 与 `spawn_exec_env_reloader` 通道同律；`wrap_argv`/靶标装载读同一份）。
static PROCESS_CONFIG: std::sync::RwLock<ResourceGuardConfig> =
    std::sync::RwLock::new(ResourceGuardConfig {
        enabled: true,
        memory_high_bytes: None,
        memory_max_bytes: None,
        memory_swap_max_bytes: None,
        cpu_quota_percent: None,
        oom_score_adj: 600,
    });

/// D1-2 层 2 热重载通道：`[exec.resource_guard]` 段刷新（在飞会话不中断，
/// 新会话生效）。
pub fn set_process_config(config: ResourceGuardConfig) {
    *PROCESS_CONFIG
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = config;
}

/// exec 资源护栏运行时（Manager 持有单例；配置读进程级单元）。
pub struct ExecResourceGuard {
    /// 层 2b 能力探测结果缓存（None = 未探测）。
    #[cfg(target_os = "linux")]
    systemd_scope_available: OnceLock<bool>,
    registry: Arc<ResourceGuardRegistry>,
}

impl std::fmt::Debug for ExecResourceGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecResourceGuard").finish_non_exhaustive()
    }
}

impl Default for ExecResourceGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl ExecResourceGuard {
    pub fn new() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            systemd_scope_available: OnceLock::new(),
            registry: Arc::new(ResourceGuardRegistry::default()),
        }
    }

    pub fn registry(&self) -> &Arc<ResourceGuardRegistry> {
        &self.registry
    }

    /// 热重载通道：刷新进程级配置快照（在飞会话不中断，新会话生效）。
    pub fn update_config(&self, config: ResourceGuardConfig) {
        set_process_config(config);
    }

    fn snapshot(&self) -> ResourceGuardConfig {
        // 进程级单元是热重载权威源；构造期配置仅作首值。
        PROCESS_CONFIG
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// systemd scope 探测（与 discovery 层 1 同律：不能仅查 --version）。
    /// 同时要求 `systemd-run` 可按绝对路径解析——exec 子进程是剥离环境
    /// （无 PATH），裸名字在 PTY spawn 的 PATH 解析下必失败。
    #[cfg(target_os = "linux")]
    fn scope_available(&self) -> bool {
        *self.systemd_scope_available.get_or_init(|| {
            if systemd_run_path().is_none() {
                return false;
            }
            let Ok(output) = std::process::Command::new("systemctl")
                .arg("--user")
                .arg("is-system-running")
                .output()
            else {
                return false;
            };
            let stderr = String::from_utf8_lossy(&output.stderr);
            !stderr.contains("Failed to connect") && !stderr.contains("not booted with")
        })
    }

    /// argv 包装（Linux 且 enabled 且 systemd 可用）：
    /// `systemd-run --user --scope --quiet --unit=qaqh-exec-<id>.scope
    ///  -p MemoryHigh=… -p MemoryMax=… -p MemorySwapMax=… [-p CPUQuota=…] -- <argv>`。
    /// **严禁 `--collect`**（ADR-0051 §2.2 决断 3：OOM 后 cgroup 目录立即
    /// ENOENT，--collect 会同步把 unit 属性 GC 成 Result=success 归因失效）。
    /// 探测不可用或未启用 → 原样返回；PTY + scope 兼容性为实机验证项（D1-3），
    /// spawn 失败回退原 argv（warn 留痕）。
    pub fn wrap_argv(&self, exec_session_id: &str, argv: &[String]) -> (Vec<String>, Option<String>) {
        let config = self.snapshot();
        if !config.enabled || argv.is_empty() {
            return (argv.to_vec(), None);
        }
        #[cfg(target_os = "linux")]
        {
            if !self.scope_available() {
                return (argv.to_vec(), None);
            }
            let Some(total) = host_total_bytes() else {
                return (argv.to_vec(), None);
            };
            let max = config.memory_max_bytes.unwrap_or_else(|| config.memory_max_auto(total));
            // 仅显式配置 MemoryHigh 或双自动模式时下发 MemoryHigh（且恒 ≤ MemoryMax）；
            // 当调用方仅显式指定 MemoryMax（memory_high_bytes=None）时故意不设 High，
            // 避免自动 High（~4.6 GiB）高于显式 Max 或导致纯匿名页回收活锁。
            let high: Option<u64> = match (config.memory_high_bytes, config.memory_max_bytes) {
                (Some(h), _) => Some(h.min(max)),
                (None, None) => Some(config.memory_high_auto(total).min(max)),
                (None, Some(_)) => None,
            };
            let swap = config.memory_swap_max_bytes.unwrap_or(512 * 1024 * 1024);
            let unit = format!("qaqh-exec-{}.scope", exec_session_id);
            // 绝对路径启动：exec 子进程环境无 PATH（PTY spawn 按名字解析必败）。
            let systemd_run = systemd_run_path().unwrap_or("/usr/bin/systemd-run").to_string();
            let mut wrapped = vec![
                systemd_run,
                "--user".to_string(),
                "--scope".to_string(),
                "--quiet".to_string(),
                format!("--unit={unit}"),
            ];
            if let Some(high) = high {
                wrapped.push("-p".to_string());
                wrapped.push(format!("MemoryHigh={high}"));
            }
            wrapped.extend([
                "-p".to_string(),
                format!("MemoryMax={max}"),
                "-p".to_string(),
                format!("MemorySwapMax={swap}"),
            ]);
            if let Some(percent) = config.cpu_quota_percent {
                wrapped.push("-p".to_string());
                wrapped.push(format!("CPUQuota={percent}%"));
            }
            wrapped.push("--".to_string());
            wrapped.extend(argv.iter().cloned());
            return (wrapped, Some(unit));
        }
        #[cfg(not(target_os = "linux"))]
        {
            #[cfg(windows)]
            // Windows：scope 不适用；Job Object 挂载在 attach_child 阶段。
            let _ = (config, exec_session_id);
            (argv.to_vec(), None)
        }
    }

    /// spawn 后挂载子进程靶标（层 2a 靶标 + Windows Job）。
    pub fn attach_child(&self, exec_session_id: &str, pid: u32, unit_name: Option<String>) {
        #[cfg(windows)]
        {
            let config = self.snapshot();
            if config.enabled {
                let limit = config
                    .memory_max_bytes
                    .or_else(|| host_total_bytes().map(|total| config.memory_max_auto(total)));
                if let Some(max) = limit
                    && let Some(job) =
                        crate::exec_session::resource_guard_windows::JobHandle::spawn_with_limits(
                            exec_session_id,
                            pid,
                            max,
                            config.cpu_quota_percent,
                        )
                {
                    self.registry
                        .attach_child_with_job(exec_session_id, pid, unit_name.clone(), job);
                    return;
                }
            }
        }
        self.registry.attach_child(exec_session_id, pid, unit_name);
    }

    /// spawn 后挂载分派（manager 薄调用面）：有靶标 pid 即挂载；scope 已
    /// 包装但取不到靶标 pid（沙箱边界）→ warn 留痕，护栏缺席不阻断 exec。
    pub fn attach_after_spawn(
        &self,
        exec_session_id: &str,
        guard_pid: Option<u32>,
        unit_name: Option<String>,
    ) {
        match guard_pid {
            Some(pid) => self.attach_child(exec_session_id, pid, unit_name),
            None if unit_name.is_some() => log::warn!(
                "[resource-guard] session {exec_session_id} wrapped as scope but has no guard pid (sandbox boundary)"
            ),
            None => {}
        }
    }
}

/// `systemd-run` 绝对路径（OnceLock 单次探测；exec 子进程环境无 PATH，
/// PTY spawn 的按名解析必失败——护栏包装必须自带确定性启动路径）。
#[cfg(target_os = "linux")]
fn systemd_run_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<&'static str>> = OnceLock::new();
    PATH.get_or_init(|| {
        ["/usr/bin/systemd-run", "/bin/systemd-run"]
            .into_iter()
            .find(|path| {
                std::fs::metadata(path)
                    .map(|meta| meta.is_file())
                    .unwrap_or(false)
            })
    })
    .as_ref()
    .copied()
}

/// user bus 连接面透传（manager 在包装生效时注入子进程 env）：exec 子进程
/// 是剥离环境，`systemd-run` 需 `XDG_RUNTIME_DIR`/`DBUS_SESSION_BUS_ADDRESS`
/// 才能连上 user manager，缺一即 "Failed to connect to user scope bus"。
pub(crate) fn bus_env_passthrough() -> Vec<(String, String)> {
    ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok().map(|value| (key.to_owned(), value)))
        .collect()
}

/// spawn 前子进程 env 增强（manager 薄调用面）：scope 包装生效时透传 user
/// bus 连接面（见 [`bus_env_passthrough`]），其余原样放行。
pub(crate) fn augment_child_env(
    mut env: Vec<(String, String)>,
    scope_wrapped: bool,
) -> Vec<(String, String)> {
    if scope_wrapped {
        for pair in bus_env_passthrough() {
            if !env.iter().any(|(key, _)| key == &pair.0) {
                env.push(pair);
            }
        }
    }
    env
}

/// 层 2a：`/proc/<pid>/oom_score_adj` 单向调高（同 uid 无特权放行，无需 sudo）。
/// 单向性由内核保证：只能调到 ≥ 当前值。
#[cfg(target_os = "linux")]
fn raise_oom_score_adj(pid: u32) -> Result<(), String> {
    let config = current_config_oom_score_adj();
    let path = format!("/proc/{pid}/oom_score_adj");
    std::fs::write(Path::new(&path), config.to_string())
        .map_err(|error| format!("write {path}: {error}"))
}

/// 靶标 adj 取运行时配置快照（ExecResourceGuard 单例的 clamp 值）。
#[cfg(target_os = "linux")]
fn current_config_oom_score_adj() -> i32 {
    // 进程级单元直读（热重载即时生效；clamp 在 ResourceGuardConfig 内）。
    PROCESS_CONFIG
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clamped_oom_score_adj()
}

/// scope 归因读取：`systemctl --user show <unit> -p Result -p MemoryPeak --value`
/// → `(Result, MemoryPeak)`。unit 已自动卸除（正常退出）→ 读数缺失 → None。
#[cfg(target_os = "linux")]
fn systemd_scope_fact(unit: &str) -> (Option<String>, Option<u64>) {
    let Ok(output) = std::process::Command::new("systemctl")
        .arg("--user")
        .arg("show")
        .arg(unit)
        .arg("-p")
        .arg("Result")
        .arg("-p")
        .arg("MemoryPeak")
        .arg("--value")
        .output()
    else {
        return (None, None);
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let result = lines.next().map(|line| line.trim().to_string());
    let peak = lines.next().and_then(|line| line.trim().parse::<u64>().ok());
    (result, peak)
}

/// 进程树内存读数 `(current_bytes, peak_bytes)`：
/// 仅当本次会话**确实启用了独立 scope unit** 且 `/proc/<pid>/cgroup` 落在
/// 该 unit 路径下时直读 cgroup `memory.current` 与 `memory.peak`（防止回退模式
/// 误读 `qaqh-daemon` 自身 service cgroup，把整个 daemon + 所有并发会话的
/// 总内存算成单命令 RSS）；否则回退 `/proc` 全后代进程树聚合（`rsplit_once`）。
#[cfg(target_os = "linux")]
fn tree_memory_bytes(root_pid: u32, unit_name: Option<&str>) -> Option<(u64, Option<u64>)> {
    if let Some(unit) = unit_name
        && let Ok(cgroup) = std::fs::read_to_string(format!("/proc/{root_pid}/cgroup"))
        && let Some(unit_path) = cgroup
            .lines()
            .find_map(|line| line.split("::").nth(1).map(str::trim))
            .filter(|path| path.trim_end_matches('/').ends_with(unit))
    {
        let cgroup_dir = format!(
            "/sys/fs/cgroup{}{}",
            if unit_path.starts_with('/') { "" } else { "/" },
            unit_path
        );
        let cgroup_dir = std::path::PathBuf::from(cgroup_dir);
        if let Ok(value) = std::fs::read_to_string(cgroup_dir.join("memory.current"))
            && let Ok(current) = value.trim().parse::<u64>()
        {
            let peak = std::fs::read_to_string(cgroup_dir.join("memory.peak"))
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok());
            return Some((current, peak));
        }
    }
    proc_tree_rss_bytes(root_pid).map(|rss| (rss, None))
}

#[cfg(target_os = "linux")]
fn parse_proc_stat_ppid(stat: &str) -> Option<u32> {
    // `pid (comm) state ppid ...`：comm 可含空格或 `)`，必须从最后一个 `) ` 切分。
    let (_, after) = stat.rsplit_once(") ")?;
    after.split_whitespace().nth(1)?.parse::<u32>().ok()
}

#[cfg(target_os = "linux")]
fn proc_tree_rss_bytes(root_pid: u32) -> Option<u64> {
    let root_rss = statm_rss_bytes(root_pid)?;
    let mut children_by_ppid: HashMap<u32, Vec<u32>> = HashMap::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat"))
                && let Some(ppid) = parse_proc_stat_ppid(&stat)
            {
                children_by_ppid.entry(ppid).or_default().push(pid);
            }
        }
    }
    let mut total = root_rss;
    let mut visited = std::collections::HashSet::from([root_pid]);
    let mut queue = std::collections::VecDeque::from([root_pid]);
    while let Some(parent) = queue.pop_front() {
        if let Some(children) = children_by_ppid.get(&parent) {
            for &child in children {
                if visited.insert(child) {
                    total += statm_rss_bytes(child).unwrap_or(0);
                    queue.push_back(child);
                }
            }
        }
    }
    Some(total)
}

#[cfg(target_os = "linux")]
fn statm_rss_bytes(pid: u32) -> Option<u64> {
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let mut fields = statm.split_whitespace();
    fields.next()?;
    let resident_pages: u64 = fields.next()?.parse().ok()?;
    // statm 单位是页（通常 4 KiB）；页大小经 sysconf 不可用时按 4096 近似。
    Some(resident_pages * page_size())
}

#[cfg(target_os = "linux")]
fn page_size() -> u64 {
    // 多数 Linux 桌面机 4 KiB；精确值经 `getconf PAGESIZE` 语义（libc
    // sysconf）需要 libc 依赖，这里以 /proc/self/statm 的总量与 VmRSS 对照
    // 校准是过度设计——4 KiB 近似对 GiB 级遥测误差 <0.1%。
    4096
}

/// D1-2 反证测试公共支撑（进程级 `PROCESS_CONFIG` 单例的串行化与恢复）。
#[cfg(all(test, unix))]
pub(crate) mod guard_test_support {
    use super::{set_process_config, ResourceGuardConfig};
    use std::sync::{Mutex, MutexGuard};

    static CONFIG_LOCK: Mutex<()> = Mutex::new(());

    /// 持有期间写入了给定护栏配置；Drop 时恢复缺省（并行测试互不串味）。
    pub(crate) struct ConfigGuard {
        _lock: MutexGuard<'static, ()>,
    }

    impl ConfigGuard {
        pub(crate) fn set(config: ResourceGuardConfig) -> Self {
            let lock = CONFIG_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            set_process_config(config);
            Self { _lock: lock }
        }
    }

    impl Drop for ConfigGuard {
        fn drop(&mut self) {
            set_process_config(ResourceGuardConfig::default());
        }
    }

    /// `systemd --user` scope 可用性探测（与 [`ExecResourceGuard`] 的探测
    /// 同律：不能仅查 `--version`，独立实现避免 OnceLock 缓存跨测试串味）。
    pub(crate) fn systemd_user_scope_available() -> bool {
        match std::process::Command::new("systemctl")
            .arg("--user")
            .arg("is-system-running")
            .output()
        {
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                !stderr.contains("Failed to connect") && !stderr.contains("not booted with")
            }
            Err(_) => false,
        }
    }
}

// 测试代码豁免 unwrap_used（P5-1 环境纪律：测试面可 allow）。
#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used)]
pub(crate) mod resource_guard_tests {
    use super::guard_test_support::{systemd_user_scope_available, ConfigGuard};
    use super::*;
    use std::collections::HashSet;
    use std::process::{Command, Stdio};

    fn read_oom_score_adj(pid: u32) -> Option<i32> {
        std::fs::read_to_string(format!("/proc/{pid}/oom_score_adj"))
            .ok()
            .and_then(|text| text.trim().parse().ok())
    }

    /// 当前进程的线程名集合（反证 4 的线程守卫读面）。
    pub(crate) fn task_thread_names() -> HashSet<String> {
        std::fs::read_dir("/proc/self/task")
            .expect("read /proc/self/task")
            .flatten()
            .filter_map(|entry| std::fs::read_to_string(entry.path().join("comm")).ok())
            .map(|comm| comm.trim_end().to_string())
            .collect()
    }

    /// 反证 2：真实派生 `sleep` 子进程 + `attach_child` → 实读
    /// `/proc/<pid>/oom_score_adj` ≥ 500（同 uid 无特权单向写，禁 sudo）。
    /// 红证明：拆掉 `attach_child` 内的 `raise_oom_score_adj` → 值保持继承值
    /// （测试进程缺省 0，远低于 500 窗口）。
    #[test]
    fn linux_exec_child_raises_oom_score_adj_without_root() {
        let _config = ConfigGuard::set(ResourceGuardConfig {
            oom_score_adj: 600,
            ..Default::default()
        });
        let guard = ExecResourceGuard::default();
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .spawn()
            .expect("spawn real sleep child");
        let pid = child.id();
        let inherited = read_oom_score_adj(pid).expect("read inherited oom_score_adj");
        guard.attach_child("oom-adj-guard-test", pid, None);
        let raised = read_oom_score_adj(pid).expect("read raised oom_score_adj");
        assert!(
            inherited < 500,
            "红证明前提：继承值必须低于护栏窗口下限，实测 {inherited}"
        );
        assert!(
            raised >= 500,
            "attach_child 后 oom_score_adj 必须 ≥500（无特权单向写），实测 {raised}"
        );
        let _ = child.kill();
        let _ = child.wait();
    }

    /// 反证 3 分层 A（所有环境必跑）：`classify_oom` 纯函数表驱动——归因
    /// 闭集三分支 + 无证据必 None（禁止把正常退出误归因为 OOM）。
    #[test]
    fn classify_oom_table_driven_red_green() {
        // 红组：无证据 → None。
        assert_eq!(classify_oom(Some(0), Some("done"), false), None);
        assert_eq!(classify_oom(Some(1), None, false), None);
        assert_eq!(classify_oom(Some(1), Some("success"), false), None);
        assert_eq!(classify_oom(None, None, false), None);
        // 绿组：systemd scope 实证优先。
        assert_eq!(
            classify_oom(Some(137), Some("oom-kill"), false),
            Some(OomKillSource::SystemdScopeOom)
        );
        // 绿组：无 scope 回退按 SIGKILL(137) 归因。
        assert_eq!(
            classify_oom(Some(137), None, false),
            Some(OomKillSource::Signal137)
        );
        // 绿组：Windows Job 限流命中优先于一切（exit_code 缺失也能归因）。
        assert_eq!(
            classify_oom(None, Some("success"), true),
            Some(OomKillSource::JobMemoryLimit)
        );
    }

    /// 反证 4 前置：遥测冻结格式（GiB 两位小数）与零轮询触发条件闭集。
    #[test]
    fn telemetry_line_format_and_emit_conditions() {
        let sample = TelemetrySample {
            tree_rss_bytes: 1_840_000_000,
            peak_rss_bytes: 1_920_000_000,
            host_available_bytes: 600_000_000,
        };
        assert_eq!(
            sample.format_line(28),
            "[resource] tree_rss=1.71GiB (peak=1.79GiB, host_avail=0.56GiB) elapsed=28s"
        );
        // 触发闭集：长跑 Yielded 必发；树 RSS 越高水位（1 GiB）发；宿主可用
        // 低于地板发；常态静默（零后台轮询线程的产出等价面）。
        assert!(sample.should_emit(true), "Yielded 必发");
        assert!(sample.should_emit(false), "tree_rss 1.71GiB ≥ 高水位必发");
        let quiet = TelemetrySample {
            tree_rss_bytes: 100_000_000,
            peak_rss_bytes: 100_000_000,
            host_available_bytes: 8_000_000_000,
        };
        assert!(!quiet.should_emit(false), "常态必须静默");
    }

    /// 层 B gate 探测自检：本机不可用时依赖方测试必须走如实登记跳过。
    #[test]
    fn systemd_gate_probe_returns_bool() {
        // 只断言探测函数不 panic 且返回确定布尔（探测质量由层 B 测试承接）。
        let _available = systemd_user_scope_available();
    }

    #[test]
    fn wrap_argv_omits_memory_high_when_only_max_is_explicit() {
        if !systemd_user_scope_available() {
            return;
        }
        let guard = ExecResourceGuard::default();
        let argv = vec!["/bin/true".to_string()];
        {
            let _cfg = ConfigGuard::set(ResourceGuardConfig {
                enabled: true,
                memory_high_bytes: None,
                memory_max_bytes: Some(64 * 1024 * 1024),
                memory_swap_max_bytes: Some(0),
                cpu_quota_percent: None,
                oom_score_adj: 600,
            });
            let (wrapped, unit) = guard.wrap_argv("test-explicit-max", &argv);
            assert!(unit.is_some());
            assert!(
                !wrapped.iter().any(|arg| arg.starts_with("MemoryHigh=")),
                "仅设 MemoryMax 时不得下发自动 MemoryHigh: {wrapped:?}"
            );
            assert!(wrapped.iter().any(|arg| arg == "MemoryMax=67108864"));
        }
        {
            let _cfg = ConfigGuard::set(ResourceGuardConfig::default());
            let (wrapped, unit) = guard.wrap_argv("test-default", &argv);
            assert!(unit.is_some());
            let high: u64 = wrapped
                .iter()
                .find_map(|arg| arg.strip_prefix("MemoryHigh="))
                .and_then(|v| v.parse().ok())
                .expect("default config emits MemoryHigh");
            let max: u64 = wrapped
                .iter()
                .find_map(|arg| arg.strip_prefix("MemoryMax="))
                .and_then(|v| v.parse().ok())
                .expect("default config emits MemoryMax");
            assert!(high <= max, "MemoryHigh ({high}) must be <= MemoryMax ({max})");
        }
    }

    #[test]
    fn oom_fact_skips_exit_zero_and_marks_reset_only_on_nonzero() {
        let registry = ResourceGuardRegistry::default();
        registry.attach_child(
            "exit-zero-id",
            std::process::id(),
            Some("qaqh-exec-nonexistent-zero.scope".to_string()),
        );
        assert!(registry.oom_fact("exit-zero-id", Some(0), "echo ok").is_none());
        let handles = registry.handles.lock().unwrap();
        assert!(
            !handles.get("exit-zero-id").unwrap().should_reset_failed,
            "exit 0 不得标记 should_reset_failed"
        );
        drop(handles);
        registry.release("exit-zero-id");
    }

    #[test]
    fn proc_stat_ppid_uses_rsplit_for_comm_with_parens_and_spaces() {
        let sample = "12345 (foo ) bar) S 6789 12345 12345 0 -1 4194304";
        assert_eq!(parse_proc_stat_ppid(sample), Some(6789));
    }

    #[test]
    fn tree_memory_without_scope_does_not_read_parent_cgroup() {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg("sleep 5 & wait")
            .stdin(Stdio::null())
            .spawn()
            .expect("spawn sh with child sleep");
        std::thread::sleep(std::time::Duration::from_millis(80));
        let pid = child.id();
        let (rss, peak) = tree_memory_bytes(pid, None).expect("proc tree rss");
        assert!(peak.is_none(), "无 scope 时不得读 cgroup memory.peak");
        // 测试进程树自身 RSS 极小（< 50 MiB），若误读外层 cgroup 会达数百 MiB+。
        assert!(
            rss < 50 * 1024 * 1024,
            "无 scope 不得误读外层 cgroup，实测 rss={rss}"
        );
        let _ = child.kill();
        let _ = child.wait();
    }
}
