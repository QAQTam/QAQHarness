#![allow(unsafe_code)]

use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct ResourceGuardConfig {

    pub enabled: bool,

    pub memory_high_bytes: Option<u64>,

    pub memory_max_bytes: Option<u64>,

    pub memory_swap_max_bytes: Option<u64>,

    pub cpu_quota_percent: Option<u8>,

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

    pub fn clamped_oom_score_adj(&self) -> i32 {
        self.oom_score_adj.clamp(500, 700)
    }

    pub fn memory_high_auto(&self, host_total: u64) -> u64 {
        let mib = 1024 * 1024;
        let sixty_percent = host_total * 60 / 100;
        let reserve = host_total.saturating_sub(2 * 1024 * mib);
        512 * mib + (sixty_percent.min(reserve)).saturating_sub(512 * mib).max(0)
    }

    pub fn memory_max_auto(&self, host_total: u64) -> u64 {
        let mib = 1024 * 1024;
        let seventy_five_percent = host_total * 75 / 100;
        let reserve = host_total.saturating_sub(1200 * mib);
        768 * mib + (seventy_five_percent.min(reserve)).saturating_sub(768 * mib).max(0)
    }
}

pub(crate) fn host_total_bytes() -> Option<u64> {
    host_meminfo().map(|(total, _)| total)
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OomKillSource {

    SystemdScopeOom,

    Signal137,

    JobMemoryLimit,
}

#[derive(Debug, Clone)]
pub struct OomKillFact {
    pub source: OomKillSource,

    pub scope: String,
    pub peak_rss_bytes: Option<u64>,
    pub recovery_hint: String,
}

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

struct GuardHandle {
    unit_name: Option<String>,
    #[cfg(target_os = "linux")]
    pid: Option<u32>,

    peak_rss_bytes: Option<u64>,

    should_reset_failed: bool,

    #[cfg(windows)]
    job: Option<crate::process::exec_session::resource_guard_windows::JobHandle>,
}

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

    pub fn attach_child(&self, exec_session_id: &str, pid: u32, unit_name: Option<String>) {
        self.attach_child_inner(exec_session_id, pid, unit_name, None)
    }

    #[cfg(windows)]
    pub fn attach_child_with_job(
        &self,
        exec_session_id: &str,
        pid: u32,
        unit_name: Option<String>,
        job: crate::process::exec_session::resource_guard_windows::JobHandle,
    ) {
        self.attach_child_inner(exec_session_id, pid, unit_name, Some(job))
    }

    #[allow(unused_variables)]
    fn attach_child_inner(
        &self,
        exec_session_id: &str,
        pid: u32,
        unit_name: Option<String>,
        #[cfg(windows)] job: Option<crate::process::exec_session::resource_guard_windows::JobHandle>,
        #[cfg(not(windows))] job: Option<std::marker::PhantomData<()>>,
    ) {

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

    pub fn oom_fact(
        &self,
        exec_session_id: &str,
        exit_code: Option<i32>,
        command: &str,
    ) -> Option<OomKillFact> {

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

#[derive(Debug, Clone, Copy)]
pub struct TelemetrySample {
    pub tree_rss_bytes: u64,
    pub peak_rss_bytes: u64,
    pub host_available_bytes: u64,
}

impl TelemetrySample {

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

    pub fn should_emit(&self, yielded: bool) -> bool {
        const HIGH_WATERMARK: u64 = 1024 * 1024 * 1024;
        yielded
            || self.tree_rss_bytes >= HIGH_WATERMARK
            || self.host_available_bytes <= HIGH_WATERMARK
    }
}

static PROCESS_CONFIG: std::sync::RwLock<ResourceGuardConfig> =
    std::sync::RwLock::new(ResourceGuardConfig {
        enabled: true,
        memory_high_bytes: None,
        memory_max_bytes: None,
        memory_swap_max_bytes: None,
        cpu_quota_percent: None,
        oom_score_adj: 600,
    });

pub fn set_process_config(config: ResourceGuardConfig) {
    *PROCESS_CONFIG
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = config;
}

pub struct ExecResourceGuard {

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

    pub fn update_config(&self, config: ResourceGuardConfig) {
        set_process_config(config);
    }

    fn snapshot(&self) -> ResourceGuardConfig {

        PROCESS_CONFIG
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    #[cfg(target_os = "linux")]
    fn scope_available(&self) -> bool {
        *self.systemd_scope_available.get_or_init(|| {
            if systemd_run_path().is_none() {
                return false;
            }
            probe_systemd_user_running()
        })
    }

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

            let high: Option<u64> = match (config.memory_high_bytes, config.memory_max_bytes) {
                (Some(h), _) => Some(h.min(max)),
                (None, None) => Some(config.memory_high_auto(total).min(max)),
                (None, Some(_)) => None,
            };
            let swap = config.memory_swap_max_bytes.unwrap_or(512 * 1024 * 1024);
            let unit = format!("qaqh-exec-{}.scope", exec_session_id);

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

            let _ = (config, exec_session_id);
            (argv.to_vec(), None)
        }
    }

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
                        crate::process::exec_session::resource_guard_windows::JobHandle::spawn_with_limits(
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

#[cfg(target_os = "linux")]
pub(crate) fn probe_systemd_user_running() -> bool {
    let mut child = match std::process::Command::new("systemctl")
        .args(["--user", "is-system-running"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stderr.take() {
                    use std::io::Read as _;
                    let _ = pipe.read_to_string(&mut stderr);
                }
                return !stderr.contains("Failed to connect")
                    && !stderr.contains("not booted with");
            }
            Ok(None) if std::time::Instant::now() < deadline => {
                // ALLOW-POLL: bounded 2s wait preventing systemctl --user hangs
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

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

pub(crate) fn bus_env_passthrough() -> Vec<(String, String)> {
    ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok().map(|value| (key.to_owned(), value)))
        .collect()
}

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

#[cfg(target_os = "linux")]
fn raise_oom_score_adj(pid: u32) -> Result<(), String> {
    let config = current_config_oom_score_adj();
    let path = format!("/proc/{pid}/oom_score_adj");
    std::fs::write(Path::new(&path), config.to_string())
        .map_err(|error| format!("write {path}: {error}"))
}

#[cfg(target_os = "linux")]
fn current_config_oom_score_adj() -> i32 {

    PROCESS_CONFIG
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clamped_oom_score_adj()
}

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

    Some(resident_pages * page_size())
}

#[cfg(target_os = "linux")]
fn page_size() -> u64 {

    4096
}

#[cfg(all(test, unix))]
pub(crate) mod guard_test_support {
    use super::{set_process_config, ResourceGuardConfig};
    use std::sync::{Mutex, MutexGuard};

    static CONFIG_LOCK: Mutex<()> = Mutex::new(());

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

    pub(crate) fn systemd_user_scope_available() -> bool {
        #[cfg(target_os = "linux")]
        {
            super::probe_systemd_user_running()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }
}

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

    pub(crate) fn task_thread_names() -> HashSet<String> {
        std::fs::read_dir("/proc/self/task")
            .expect("read /proc/self/task")
            .flatten()
            .filter_map(|entry| std::fs::read_to_string(entry.path().join("comm")).ok())
            .map(|comm| comm.trim_end().to_string())
            .collect()
    }

    #[test]
    fn linux_exec_child_raises_oom_score_adj_without_root() {
        let _config = ConfigGuard::set(ResourceGuardConfig {
            oom_score_adj: 600,
            ..Default::default()
        });
        let guard = ExecResourceGuard::default();
        let child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .spawn()
            .expect("spawn real sleep child");
        struct KillOnDrop(std::process::Child);
        impl Drop for KillOnDrop {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let pid = child.id();
        let _reap = KillOnDrop(child);
        let inherited = read_oom_score_adj(pid).expect("read inherited oom_score_adj");
        guard.attach_child("oom-adj-guard-test", pid, None);
        let raised = read_oom_score_adj(pid).expect("read raised oom_score_adj");
        if inherited < 500 {
            assert!(
                raised >= 500,
                "attach_child 后 oom_score_adj 必须 ≥500（无特权单向写），实测 {raised}"
            );
        } else {
            assert!(
                raised >= inherited,
                "runner 初始 oom_score_adj={inherited}，attach_child 不得降低，实测 {raised}"
            );
        }
    }

    #[test]
    fn classify_oom_table_driven_red_green() {

        assert_eq!(classify_oom(Some(0), Some("done"), false), None);
        assert_eq!(classify_oom(Some(1), None, false), None);
        assert_eq!(classify_oom(Some(1), Some("success"), false), None);
        assert_eq!(classify_oom(None, None, false), None);

        assert_eq!(
            classify_oom(Some(137), Some("oom-kill"), false),
            Some(OomKillSource::SystemdScopeOom)
        );

        assert_eq!(
            classify_oom(Some(137), None, false),
            Some(OomKillSource::Signal137)
        );

        assert_eq!(
            classify_oom(None, Some("success"), true),
            Some(OomKillSource::JobMemoryLimit)
        );
    }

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

        assert!(sample.should_emit(true), "Yielded 必发");
        assert!(sample.should_emit(false), "tree_rss 1.71GiB ≥ 高水位必发");
        let quiet = TelemetrySample {
            tree_rss_bytes: 100_000_000,
            peak_rss_bytes: 100_000_000,
            host_available_bytes: 8_000_000_000,
        };
        assert!(!quiet.should_emit(false), "常态必须静默");
    }

    #[test]
    fn systemd_gate_probe_returns_bool() {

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
        // ALLOW-POLL: 测试侧等待子进程树就绪后再读 cgroup
        std::thread::sleep(std::time::Duration::from_millis(80));
        let pid = child.id();
        let (rss, peak) = tree_memory_bytes(pid, None).expect("proc tree rss");
        assert!(peak.is_none(), "无 scope 时不得读 cgroup memory.peak");

        assert!(
            rss < 50 * 1024 * 1024,
            "无 scope 不得误读外层 cgroup，实测 rss={rss}"
        );
        let _ = child.kill();
        let _ = child.wait();
    }
}
