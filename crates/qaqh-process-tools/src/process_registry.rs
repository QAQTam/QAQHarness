
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum ProcStatus {
    Running,
    Exited(i32),
    Killed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillOutcome {

    Killed,

    TombstoneCleaned,

    NoOsPid,

    NotFound,
}

impl KillOutcome {

    pub fn cleaned(self) -> bool {
        !matches!(self, KillOutcome::NoOsPid)
    }

    pub fn content(self, id: u32) -> String {
        match self {
            KillOutcome::Killed => format!("Process {id} killed."),
            KillOutcome::TombstoneCleaned => {
                format!(
                    "Process {id} entry was evicted; its orphan descendants were cleaned by os_pid."
                )
            }
            KillOutcome::NoOsPid => {
                format!("Process {id} has no os_pid to clean up; nothing to kill.")
            }
            KillOutcome::NotFound => format!("process.kill: process {id} not found"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessWriteStop {
    Cancelled,
    TimedOut,
    Io,
}

#[derive(Debug)]
pub struct ProcessWriteError {
    pub stop: ProcessWriteStop,
    pub bytes_written: usize,
    pub message: String,
}

impl std::fmt::Display for ProcessWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({} bytes written)", self.message, self.bytes_written)
    }
}

impl std::error::Error for ProcessWriteError {}

fn char_safe_tail(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len() - max_bytes;
    while !s.is_char_boundary(start) {
        start += 1;
    }

    s.get(start..).unwrap_or(s)
}

#[derive(Default)]
pub struct FullCapture {
    text: String,
}

pub const FULL_CAPTURE_BYTE_CAP: usize = 5 * 1024 * 1024;

impl FullCapture {
    fn push(&mut self, chunk: &str) {
        let remaining = FULL_CAPTURE_BYTE_CAP.saturating_sub(self.text.len());
        if remaining == 0 {
            return;
        }
        if chunk.len() <= remaining {
            self.text.push_str(chunk);
        } else {

            let cut = chunk
                .char_indices()
                .map(|(i, _)| i)
                .take_while(|&i| i <= remaining)
                .last()
                .unwrap_or(0);
            if cut > 0 {
                self.text.push_str(chunk.get(..cut).unwrap_or(chunk));
            }
        }
    }
}

pub struct ProcEntry {
    pub id: u32,
    pub name: String,

    owner: Mutex<String>,
    pub status: Arc<Mutex<ProcStatus>>,

    terminal_at: Arc<Mutex<Option<Instant>>>,

    pub started_at: Instant,
    pub output: Arc<Mutex<String>>,
    pub stderr: Arc<Mutex<String>>,

    pub full_output: Arc<Mutex<FullCapture>>,
    pub full_stderr: Arc<Mutex<FullCapture>>,

    pub answer: Arc<Mutex<Option<String>>>,
    child: Arc<Mutex<Option<std::process::Child>>>,

    kill_gate: Arc<Mutex<()>>,

    kill_in_progress: bool,

    os_pid: Arc<Mutex<Option<u32>>>,

    last_exit_code: Arc<Mutex<Option<i32>>>,

    pty_writer: Arc<Mutex<Option<Box<dyn std::io::Write + Send>>>>,
}

const EVICT_AFTER_TERMINAL: Duration = Duration::from_secs(600);

pub const TOMBSTONE_CAPACITY: usize = 256;

pub const MAX_TRACKED_PROCESSES: usize = 256;

const RANDOM_PROCESS_ID_RANGE: std::ops::Range<u32> = 1_000..100_000;

fn should_use_deterministic_process_ids() -> bool {
    cfg!(test) || std::env::var_os("QAQH_DETERMINISTIC_PROCESS_IDS").is_some()
}

fn pseudo_random_process_id() -> u32 {
    use std::hash::{BuildHasher, Hasher};

    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(counter);
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0),
    );
    let span = u64::from(RANDOM_PROCESS_ID_RANGE.end - RANDOM_PROCESS_ID_RANGE.start);
    (u64::from(RANDOM_PROCESS_ID_RANGE.start) + hasher.finish() % span) as u32
}

pub struct Tombstone {
    pub id: u32,
    pub name: String,

    pub owner: String,

    pub status: ProcStatus,
    pub exit_code: Option<i32>,
    pub os_pid: Option<u32>,
    pub started_at: Instant,
    pub evicted_at: Instant,
}

impl Tombstone {

    fn mark_killed(&mut self) {
        if let ProcStatus::Exited(code) = self.status {
            self.exit_code = Some(code);
        }
        self.status = ProcStatus::Killed;
        self.os_pid = None;
    }
}

static REGISTRY: std::sync::LazyLock<Mutex<ProcessRegistry>> =
    std::sync::LazyLock::new(|| Mutex::new(ProcessRegistry::new()));

pub struct ProcessRegistry {
    entries: HashMap<u32, ProcEntry>,

    tombstones: VecDeque<Tombstone>,
    next_id: u32,
}

impl ProcessRegistry {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            tombstones: VecDeque::new(),
            next_id: 1,
        }
    }

    fn with<R>(f: impl FnOnce(&mut ProcessRegistry) -> R) -> R {
        f(&mut REGISTRY.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn evict_stale_entries(&mut self, now: Instant) {
        self.evict_terminal_entries(now, Some(EVICT_AFTER_TERMINAL));
    }

    fn evict_terminal_entries(&mut self, now: Instant, older_than: Option<Duration>) {
        let mut stale: Vec<(u32, Tombstone)> = Vec::new();
        for (id, e) in &self.entries {
            let status = e.status.lock().unwrap_or_else(|er| er.into_inner()).clone();
            if e.kill_in_progress || matches!(status, ProcStatus::Running) {
                continue;
            }

            let terminal_at = {
                let mut guard = e.terminal_at.lock().unwrap_or_else(|er| er.into_inner());
                match *guard {
                    Some(t) => t,
                    None => {
                        *guard = Some(now);
                        continue;
                    }
                }
            };
            if let Some(threshold) = older_than
                && now.saturating_duration_since(terminal_at) <= threshold
            {
                continue;
            }
            let exit_code = *e.last_exit_code.lock().unwrap_or_else(|er| er.into_inner());
            stale.push((
                *id,
                Tombstone {
                    id: *id,
                    name: e.name.clone(),
                    owner: e.owner.lock().unwrap_or_else(|er| er.into_inner()).clone(),
                    status,
                    exit_code,
                    os_pid: *e.os_pid.lock().unwrap_or_else(|er| er.into_inner()),
                    started_at: e.started_at,
                    evicted_at: now,
                },
            ));
        }
        for (id, tombstone) in stale {
            if let Some(e) = self.entries.remove(&id) {
                *e.child.lock().unwrap_or_else(|er| er.into_inner()) = None;
            }
            log::debug!(
                "[registry] evicted terminal process {id} ({}), os_pid={:?} kept as tombstone",
                tombstone.name,
                tombstone.os_pid
            );
            self.remember_tombstone(tombstone);
        }
    }

    fn enforce_capacity(&mut self, now: Instant) {
        if self.entries.len() < MAX_TRACKED_PROCESSES {
            return;
        }
        self.evict_terminal_entries(now, None);
        if self.entries.len() >= MAX_TRACKED_PROCESSES {
            log::warn!(
                "[registry] {} live processes at soft cap {}; keeping them (running processes are never dropped)",
                self.entries.len(),
                MAX_TRACKED_PROCESSES
            );
        }
    }

    fn allocate_id(&mut self) -> u32 {
        if should_use_deterministic_process_ids() {
            return self.next_deterministic_id();
        }
        for _ in 0..64 {
            let candidate = pseudo_random_process_id();
            if !self.entries.contains_key(&candidate) && self.tombstone(candidate).is_none() {
                return candidate;
            }
        }

        log::warn!("[registry] random id allocation exhausted retries; falling back to counter");
        self.next_deterministic_id()
    }

    fn next_deterministic_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        if self.next_id == u32::MAX {
            log::error!("[registry] process id space exhausted");
        }
        id
    }

    fn remember_tombstone(&mut self, tombstone: Tombstone) {
        self.tombstones.push_back(tombstone);
        while self.tombstones.len() > TOMBSTONE_CAPACITY {
            if let Some(dropped) = self.tombstones.pop_front() {
                log::debug!(
                    "[registry] tombstone {} dropped (capacity {}), os_pid={:?} cleanup info discarded",
                    dropped.id,
                    TOMBSTONE_CAPACITY,
                    dropped.os_pid
                );
            }
        }
    }

    fn tombstone(&self, id: u32) -> Option<&Tombstone> {
        self.tombstones.iter().find(|t| t.id == id)
    }

    fn tombstone_mut(&mut self, id: u32) -> Option<&mut Tombstone> {
        self.tombstones.iter_mut().find(|t| t.id == id)
    }

    pub fn register(name: &str) -> u32 {
        Self::with(|r| {

            r.evict_stale_entries(std::time::Instant::now());
            r.enforce_capacity(std::time::Instant::now());
            let id = r.allocate_id();
            r.entries.insert(
                id,
                ProcEntry {
                    id,
                    name: name.to_string(),
                    owner: Mutex::new(String::new()),
                    status: Arc::new(Mutex::new(ProcStatus::Running)),
                    full_output: Arc::new(Mutex::new(FullCapture::default())),
                    full_stderr: Arc::new(Mutex::new(FullCapture::default())),
                    terminal_at: Arc::new(Mutex::new(None)),
                    started_at: Instant::now(),
                    output: Arc::new(Mutex::new(String::new())),
                    stderr: Arc::new(Mutex::new(String::new())),
                    answer: Arc::new(Mutex::new(None)),
                    child: Arc::new(Mutex::new(None)),
                    kill_gate: Arc::new(Mutex::new(())),
                    kill_in_progress: false,
                    os_pid: Arc::new(Mutex::new(None)),
                    last_exit_code: Arc::new(Mutex::new(None)),
                    pty_writer: Arc::new(Mutex::new(None)),
                },
            );
            id
        })
    }

    pub fn set_owner(id: u32, session_id: &str) {
        if session_id.is_empty() {
            return;
        }
        Self::with(|r| {
            if let Some(entry) = r.entries.get(&id) {
                *entry.owner.lock().unwrap_or_else(|e| e.into_inner()) = session_id.to_string();
            }
        });
    }

    pub fn owner_of(id: u32) -> Option<String> {
        Self::with(|r| {
            if let Some(entry) = r.entries.get(&id) {
                let owner = entry
                    .owner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                return (!owner.is_empty()).then_some(owner);
            }
            r.tombstone(id)
                .map(|tombstone| tombstone.owner.clone())
                .filter(|owner| !owner.is_empty())
        })
    }

    pub fn attach_child(id: u32, child: std::process::Child) {
        let gate = Self::with(|r| r.entries.get(&id).map(|entry| Arc::clone(&entry.kill_gate)));
        let Some(gate) = gate else {
            Self::terminate_child_and_wait(child);
            return;
        };

        let guard = gate.lock().unwrap_or_else(|e| e.into_inner());
        let mut child = Some(child);
        let attached = Self::with(|r| {
            let Some(entry) = r.entries.get(&id) else {
                return false;
            };
            if entry.kill_in_progress
                || !matches!(
                    *entry.status.lock().unwrap_or_else(|e| e.into_inner()),
                    ProcStatus::Running
                )
            {
                return false;
            }
            let process = child.take().expect("child is present until attached");
            *entry.os_pid.lock().unwrap_or_else(|e| e.into_inner()) = Some(process.id());
            *entry.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(process);
            true
        });
        drop(guard);
        if !attached && let Some(child) = child {
            Self::terminate_child_and_wait(child);
        }
    }

    pub fn attach_pty_session(id: u32, os_pid: u32, writer: Box<dyn std::io::Write + Send>) {
        let gate = Self::with(|r| r.entries.get(&id).map(|entry| Arc::clone(&entry.kill_gate)));
        let Some(gate) = gate else {
            Self::cleanup_by_pid(os_pid);
            return;
        };
        let guard = gate.lock().unwrap_or_else(|e| e.into_inner());
        let mut writer = Some(writer);
        let attached = Self::with(|r| {
            let Some(entry) = r.entries.get(&id) else {
                return false;
            };
            if entry.kill_in_progress
                || !matches!(
                    *entry.status.lock().unwrap_or_else(|e| e.into_inner()),
                    ProcStatus::Running
                )
            {
                return false;
            }
            *entry.os_pid.lock().unwrap_or_else(|e| e.into_inner()) = Some(os_pid);
            *entry.pty_writer.lock().unwrap_or_else(|e| e.into_inner()) = writer.take();
            true
        });
        drop(guard);
        if !attached {
            Self::cleanup_by_pid(os_pid);
        }
    }

    pub fn try_wait(id: u32) -> Option<i32> {
        Self::with(|r| {
            let entry = r.entries.get(&id)?;

            match *entry.status.lock().unwrap_or_else(|e| e.into_inner()) {
                ProcStatus::Exited(code) => return Some(code),
                ProcStatus::Killed => return None,
                ProcStatus::Running => {}
            }
            let mut child_opt = entry.child.lock().unwrap_or_else(|e| e.into_inner());
            let child = child_opt.as_mut()?;
            match child.try_wait().ok()? {
                Some(status) => {
                    let code = status.code().unwrap_or(-1);
                    *child_opt = None;
                    *entry
                        .last_exit_code
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(code);
                    *entry.status.lock().unwrap_or_else(|e| e.into_inner()) =
                        ProcStatus::Exited(code);
                    *entry.terminal_at.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Instant::now());
                    Some(code)
                }
                None => None,
            }
        })
    }

    pub fn write_to(
        id: u32,
        text: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        timeout: Duration,
    ) -> Result<usize, ProcessWriteError> {
        if text.is_empty() {
            return Ok(0);
        }
        let writer_arc = Self::with(|r| {
            r.entries.get(&id).and_then(|e| {
                if matches!(
                    *e.status.lock().unwrap_or_else(|e| e.into_inner()),
                    ProcStatus::Running
                ) {
                    Some(e.pty_writer.clone())
                } else {
                    None
                }
            })
        })
        .ok_or_else(|| ProcessWriteError {
            stop: ProcessWriteStop::Io,
            bytes_written: 0,
            message: format!("process {id} not found or not running"),
        })?;

        let started = Instant::now();
        let mut guard = loop {
            if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
                return Err(ProcessWriteError {
                    stop: ProcessWriteStop::Cancelled,
                    bytes_written: 0,
                    message: "write cancelled".into(),
                });
            }
            if started.elapsed() >= timeout {
                return Err(ProcessWriteError {
                    stop: ProcessWriteStop::TimedOut,
                    bytes_written: 0,
                    message: "write timed out waiting for PTY stdin".into(),
                });
            }
            match writer_arc.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::Poisoned(error)) => break error.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    // ALLOW-POLL: PTY stdin 写锁 try_lock 忙等，无 OS 事件可等待锁释放
                    std::thread::sleep(
                        Duration::from_millis(2).min(timeout.saturating_sub(started.elapsed())),
                    );
                }
            }
        };
        match guard.as_mut() {
            Some(w) => {

                let bytes = text.as_bytes();
                let mut written = 0usize;
                loop {
                    if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
                        return Err(ProcessWriteError {
                            stop: ProcessWriteStop::Cancelled,
                            bytes_written: written,
                            message: "write cancelled".into(),
                        });
                    }
                    if started.elapsed() >= timeout {
                        return Err(ProcessWriteError {
                            stop: ProcessWriteStop::TimedOut,
                            bytes_written: written,
                            message: "write timed out waiting for PTY stdin".into(),
                        });
                    }
                    match w.write(&bytes[written..]) {
                        Ok(0) => {
                            return Err(ProcessWriteError {
                                stop: ProcessWriteStop::Io,
                                bytes_written: written,
                                message: "write: zero-length write".into(),
                            });
                        }
                        Ok(n) => {
                            written += n;
                            if written == bytes.len() {
                                return Ok(bytes.len());
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            // ALLOW-POLL: 非阻塞 PTY stdin write 返回 WouldBlock，无 OS 写就绪等待原语
                            std::thread::sleep(
                                Duration::from_millis(20)
                                    .min(timeout.saturating_sub(started.elapsed())),
                            );
                        }
                        Err(e) => {
                            return Err(ProcessWriteError {
                                stop: ProcessWriteStop::Io,
                                bytes_written: written,
                                message: format!("write: {e}"),
                            });
                        }
                    }
                }
            }
            None => Err(ProcessWriteError {
                stop: ProcessWriteStop::Io,
                bytes_written: 0,
                message: format!("process {id} has no PTY stdin (not interactive)"),
            }),
        }
    }

    pub fn captured(id: u32) -> Option<(String, String)> {

        let snapshots = Self::with(|r| {
            r.entries
                .get(&id)
                .map(|e| (Arc::clone(&e.output), Arc::clone(&e.stderr)))
        })?;
        let out = snapshots.0.lock().unwrap_or_else(|er| er.into_inner()).clone();
        let err = snapshots.1.lock().unwrap_or_else(|er| er.into_inner()).clone();
        Some((out, err))
    }

    pub fn captured_full(id: u32) -> Option<(String, String)> {

        let captures = Self::with(|r| {
            r.entries
                .get(&id)
                .map(|e| (Arc::clone(&e.full_output), Arc::clone(&e.full_stderr)))
        })?;
        let out = captures
            .0
            .lock()
            .unwrap_or_else(|er| er.into_inner())
            .text
            .clone();
        let err = captures
            .1
            .lock()
            .unwrap_or_else(|er| er.into_inner())
            .text
            .clone();
        Some((out, err))
    }

    pub fn is_running(id: u32) -> bool {
        Self::with(|r| {
            r.entries.get(&id).is_some_and(|e| {
                matches!(
                    *e.status.lock().unwrap_or_else(|er| er.into_inner()),
                    ProcStatus::Running
                )
            })
        })
    }

    pub fn mark_exited(id: u32, code: i32) {
        Self::with(|r| {
            if let Some(entry) = r.entries.get(&id) {
                {
                    let mut status = entry.status.lock().unwrap_or_else(|e| e.into_inner());
                    if matches!(*status, ProcStatus::Running) {
                        *status = ProcStatus::Exited(code);
                    }
                }
                *entry.child.lock().unwrap_or_else(|e| e.into_inner()) = None;
                *entry.terminal_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            }
        });
    }

    pub fn set_answer(id: u32, answer: String) {
        Self::with(|r| {
            if let Some(entry) = r.entries.get(&id) {
                *entry.answer.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
            }
        });
    }

    pub fn append_output(id: u32, chunk: &str) {
        Self::with(|r| {
            if let Some(entry) = r.entries.get(&id) {
                entry
                    .full_output
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(chunk);
                let mut out = entry.output.lock().unwrap_or_else(|e| e.into_inner());
                out.push_str(chunk);
                if out.chars().count() > 5000 {

                    *out = crate::process_registry::char_safe_tail(out.as_str(), 4000).to_string();
                }
            }
        });
    }

    pub fn append_stderr(id: u32, chunk: &str) {
        Self::with(|r| {
            if let Some(entry) = r.entries.get(&id) {
                entry
                    .full_stderr
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(chunk);
                let mut err = entry.stderr.lock().unwrap_or_else(|e| e.into_inner());
                err.push_str(chunk);
                if err.chars().count() > 3000 {

                    *err = crate::process_registry::char_safe_tail(err.as_str(), 2000).to_string();
                }
            }
        });
    }

    pub fn list_sessions() -> Vec<serde_json::Value> {
        Self::with(|r| {
            let mut ids: Vec<u32> = r.entries.keys().copied().collect();
            ids.sort_unstable();
            ids.into_iter()
                .filter_map(|id| Self::info_locked(r, id))
                .collect()
        })
    }

    pub fn get_info(id: u32) -> Option<serde_json::Value> {
        Self::with(|r| Self::info_locked(r, id))
    }

    fn info_locked(r: &ProcessRegistry, id: u32) -> Option<serde_json::Value> {
        let Some(entry) = r.entries.get(&id) else {
            let tombstone = r.tombstone(id)?;
            return Some(Self::tombstone_info(tombstone));
        };
        let status = entry
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let output = entry
            .output
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let stderr = entry
            .stderr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let answer = entry
            .answer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let elapsed = entry.started_at.elapsed().as_secs();

        let mut info = match status {
            ProcStatus::Exited(c) => serde_json::json!({
                "id": id, "name": entry.name, "status": "exited",
                "exit_code": c, "elapsed_secs": elapsed,
                "output": output, "stderr": stderr,
            }),
            ProcStatus::Killed => serde_json::json!({
                "id": id, "name": entry.name, "status": "killed",
                "elapsed_secs": elapsed,
                "exit_code": *entry.last_exit_code.lock().unwrap_or_else(|e| e.into_inner()),
                "output": output, "stderr": stderr,
            }),
            ProcStatus::Running => serde_json::json!({
                "id": id, "name": entry.name, "status": "running",
                "elapsed_secs": elapsed,
                "output_tail": if output.len() > 500 {
                    format!("...({} total)\n{}", output.len(), char_safe_tail(&output, 500))
                } else { output.clone() },
                "stderr_tail": if stderr.len() > 300 {
                    format!("...(stderr {} total)\n{}", stderr.len(), char_safe_tail(&stderr, 300))
                } else { stderr.clone() },
                "output_size": output.len(),
            }),
        };
        if let Some(ans) = answer
            && let serde_json::Value::Object(ref mut map) = info
        {
            map.insert("answer".to_string(), serde_json::json!(ans));
        }
        Some(info)
    }

    fn tombstone_info(tombstone: &Tombstone) -> serde_json::Value {
        let (status, exit_code) = match tombstone.status {
            ProcStatus::Exited(code) => ("exited", Some(code)),
            ProcStatus::Killed => ("killed", tombstone.exit_code),
            ProcStatus::Running => ("running", None),
        };
        serde_json::json!({
            "id": tombstone.id,
            "name": tombstone.name,
            "status": status,
            "exit_code": exit_code,
            "evicted": true,
            "elapsed_secs": tombstone.started_at.elapsed().as_secs(),
            "evicted_secs_ago": tombstone.evicted_at.elapsed().as_secs(),
            "content": format!(
                "process {}: {status} (entry evicted; os_pid cleanup info retained)",
                tombstone.id
            ),
        })
    }

    fn cleanup_by_pid(pid: u32) {
        #[cfg(windows)]
        {
            use std::process::Command;

            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let _ = Command::new("taskkill")
                .args(["/pid", &pid.to_string(), "/T", "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
        #[cfg(not(windows))]
        {

            unsafe {
                libc::killpg(pid as i32, libc::SIGKILL);
            }
        }
    }

    fn finish_kill(id: u32) {
        Self::with(|r| {
            if let Some(entry) = r.entries.get_mut(&id) {
                *entry.status.lock().unwrap_or_else(|e| e.into_inner()) = ProcStatus::Killed;
                *entry.terminal_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                entry.kill_in_progress = false;
            }
        });
    }

    fn terminate_child_and_wait(mut child: std::process::Child) {
        let pid = child.id();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            use std::process::Command;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let tree_killed = Command::new("taskkill")
                .args(["/pid", &pid.to_string(), "/T", "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .is_ok_and(|status| status.success());
            if !tree_killed {
                let _ = child.kill();
            }
        }
        #[cfg(not(windows))]
        {

            let group_killed = unsafe { libc::killpg(pid as i32, libc::SIGKILL) } == 0;
            if !group_killed {
                let _ = child.kill();
            }
        }
        let _ = child.wait();
    }

    pub fn kill(id: u32) -> KillOutcome {
        enum Plan {
            Missing,
            AlreadyKilled,
            Tombstone(Option<u32>),
            Tracked(Option<std::process::Child>, Option<u32>),
        }

        let gate = Self::with(|r| r.entries.get(&id).map(|entry| Arc::clone(&entry.kill_gate)));
        let Some(gate) = gate else {
            let plan = Self::with(|r| match r.tombstone_mut(id) {
                Some(tombstone) => {
                    let pid = tombstone.os_pid;
                    tombstone.mark_killed();
                    Plan::Tombstone(pid)
                }
                None => Plan::Missing,
            });
            return match plan {
                Plan::Tombstone(Some(pid)) => {
                    Self::cleanup_by_pid(pid);
                    KillOutcome::TombstoneCleaned
                }
                Plan::Tombstone(None) => KillOutcome::NoOsPid,
                _ => KillOutcome::NotFound,
            };
        };

        let _gate = gate.lock().unwrap_or_else(|e| e.into_inner());
        let plan = Self::with(|r| {
            let Some(entry) = r.entries.get_mut(&id) else {
                return match r.tombstone_mut(id) {
                    Some(tombstone) => {
                        let pid = tombstone.os_pid;
                        tombstone.mark_killed();
                        Plan::Tombstone(pid)
                    }
                    None => Plan::Missing,
                };
            };
            let status = entry
                .status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if matches!(status, ProcStatus::Killed) {
                return Plan::AlreadyKilled;
            }
            entry.kill_in_progress = true;
            if let ProcStatus::Exited(code) = status {
                *entry
                    .last_exit_code
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(code);
            }
            let child = entry.child.lock().unwrap_or_else(|e| e.into_inner()).take();
            let pid = child
                .as_ref()
                .map(std::process::Child::id)
                .or_else(|| *entry.os_pid.lock().unwrap_or_else(|e| e.into_inner()));
            Plan::Tracked(child, pid)
        });

        match plan {
            Plan::Missing => KillOutcome::NotFound,
            Plan::AlreadyKilled => KillOutcome::Killed,
            Plan::Tombstone(Some(pid)) => {
                Self::cleanup_by_pid(pid);
                KillOutcome::TombstoneCleaned
            }
            Plan::Tombstone(None) => KillOutcome::NoOsPid,
            Plan::Tracked(Some(child), _) => {
                Self::terminate_child_and_wait(child);
                Self::finish_kill(id);
                KillOutcome::Killed
            }
            Plan::Tracked(None, Some(pid)) => {
                Self::cleanup_by_pid(pid);
                Self::finish_kill(id);
                KillOutcome::Killed
            }
            Plan::Tracked(None, None) => {
                Self::finish_kill(id);
                KillOutcome::Killed
            }
        }
    }

    #[doc(hidden)]
    pub fn tombstone_capacity_for_test() -> usize {
        TOMBSTONE_CAPACITY
    }

    #[doc(hidden)]
    pub fn tombstone_count_for_test() -> usize {
        Self::with(|r| r.tombstones.len())
    }

    #[doc(hidden)]
    pub fn attach_os_pid_for_test(id: u32, os_pid: u32) {
        Self::with(|r| {
            if let Some(entry) = r.entries.get(&id) {
                *entry.os_pid.lock().unwrap_or_else(|e| e.into_inner()) = Some(os_pid);
            }
        });
    }

    #[doc(hidden)]
    pub fn age_registration_for_test(id: u32, secs: u64) {
        Self::with(|r| {
            if let Some(entry) = r.entries.get_mut(&id) {
                let Some(back) = Instant::now().checked_sub(Duration::from_secs(secs)) else {
                    return;
                };
                entry.started_at = back;
                let mut terminal = entry.terminal_at.lock().unwrap_or_else(|e| e.into_inner());
                if terminal.is_some() {
                    *terminal = Some(back);
                }
            }
        });
    }

    #[doc(hidden)]
    pub fn age_started_only_for_test(id: u32, secs: u64) {
        Self::with(|r| {
            if let Some(entry) = r.entries.get_mut(&id)
                && let Some(back) = Instant::now().checked_sub(Duration::from_secs(secs))
            {
                entry.started_at = back;
            }
        });
    }

    pub fn wait_for(
        id: u32,
        timeout_secs: u64,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Option<serde_json::Value> {
        let start = Instant::now();
        loop {
            if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst)) {
                let mut info = Self::get_info(id)
                    .unwrap_or_else(|| serde_json::json!({ "id": id, "status": "missing" }));
                if let serde_json::Value::Object(ref mut map) = info {
                    map.insert(
                        "wait_interrupted_by_cancel".to_string(),
                        serde_json::json!(true),
                    );
                }
                return Some(info);
            }
            if start.elapsed().as_secs() > timeout_secs {
                return Self::get_info(id);
            }

            let _ = Self::try_wait(id);
            let exited = Self::with(|r| {
                r.entries
                    .get(&id)
                    .map(|e| {
                        matches!(
                            *e.status.lock().unwrap_or_else(|e| e.into_inner()),
                            ProcStatus::Exited(_) | ProcStatus::Killed
                        )
                    })
                    .unwrap_or(true)
            });
            if exited {
                return Self::get_info(id);
            }
            // ALLOW-POLL: std::process::Child 无带超时的 wait，try_wait 200ms 进程退出巡检
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pseudo_random_process_ids_stay_in_the_production_range() {
        let samples: Vec<u32> = (0..8).map(|_| pseudo_random_process_id()).collect();
        for id in &samples {
            assert!(
                RANDOM_PROCESS_ID_RANGE.contains(id),
                "id {id} 必须落在随机分配区间内"
            );
        }
        assert!(
            samples.windows(2).any(|pair| pair[0] != pair[1]),
            "连续采样不应全部相同: {samples:?}"
        );
    }

    #[test]
    fn soft_capacity_is_a_noop_below_the_limit() {
        assert!(
            MAX_TRACKED_PROCESSES >= TOMBSTONE_CAPACITY,
            "条目上限不应低于墓碑上限"
        );
        let id = ProcessRegistry::register("capacity-noop");
        ProcessRegistry::mark_exited(id, 0);
        ProcessRegistry::with(|r| r.enforce_capacity(std::time::Instant::now()));
        assert!(
            ProcessRegistry::get_info(id).is_some(),
            "低于上限时不得驱逐终态条目"
        );
    }

    #[test]
    fn captured_full_grows_with_appended_chunks() {
        let id = ProcessRegistry::register("capture-test");
        ProcessRegistry::append_output(id, "hello ");
        ProcessRegistry::append_stderr(id, "warn");
        ProcessRegistry::append_output(id, "world");
        let (out, err) = ProcessRegistry::captured_full(id).expect("entry must exist");
        assert_eq!(out, "hello world");
        assert_eq!(err, "warn");
    }

    #[test]
    fn full_capture_stops_at_byte_cap() {
        let id = ProcessRegistry::register("capture-cap-test");
        let big = "x".repeat(FULL_CAPTURE_BYTE_CAP + 4096);
        ProcessRegistry::append_output(id, &big);
        let (out, _) = ProcessRegistry::captured_full(id).expect("entry must exist");
        assert_eq!(out.len(), FULL_CAPTURE_BYTE_CAP, "完整捕获必须封顶");
    }

    #[test]
    fn is_running_transitions_to_false_on_terminal_status() {
        let id = ProcessRegistry::register("running-test");
        assert!(ProcessRegistry::is_running(id));
        ProcessRegistry::mark_exited(id, 0);
        assert!(
            !ProcessRegistry::is_running(id),
            "Exited 后不得再视为 running"
        );
        assert!(
            !ProcessRegistry::is_running(u32::MAX),
            "缺失条目视为不在运行"
        );
    }

    #[test]
    fn mark_exited_does_not_downgrade_killed() {
        let id = ProcessRegistry::register("mark-exited-killed-test");

        assert_eq!(ProcessRegistry::kill(id), KillOutcome::Killed);
        let after_kill = ProcessRegistry::get_info(id).expect("entry must exist");
        assert_eq!(after_kill["status"], "killed", "前置条件：已进 Killed");

        ProcessRegistry::mark_exited(id, 0);

        let after_settle = ProcessRegistry::get_info(id).expect("entry must exist");
        assert_eq!(
            after_settle["status"], "killed",
            "mark_exited 不得把 Killed 降级为 Exited: {after_settle}"
        );
    }

    #[test]
    fn mark_exited_still_moves_running_to_exited() {
        let id = ProcessRegistry::register("mark-exited-running-test");
        ProcessRegistry::mark_exited(id, 7);
        let info = ProcessRegistry::get_info(id).expect("entry must exist");
        assert_eq!(info["status"], "exited");
        assert_eq!(info["exit_code"], 7);
    }
}
