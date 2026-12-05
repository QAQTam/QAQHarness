use std::sync::Arc;

use tokio::sync::{broadcast, watch};

pub const SHELL_DEFAULT_COLS: u16 = 100;
pub const SHELL_DEFAULT_ROWS: u16 = 24;

pub const SHELL_REPLAY_CAP: usize = 256 * 1024;

#[cfg(feature = "local-exec")]
const SHELL_VIEWER_CAPACITY: usize = 512;

pub const SHELL_IDLE_REAP_SECS: u64 = 600;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShellOpen {
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    pub cwd: Option<String>,
    pub shell: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellFrame {
    pub offset: u64,
    pub bytes: Arc<[u8]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellInfo {
    pub id: String,
    pub pid: u32,
    pub shell: String,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    pub alive: bool,

    pub output_offset: u64,
}

pub struct ShellAttach {
    pub info: ShellInfo,
    pub replay: Vec<u8>,
    pub from_offset: u64,
    pub next_offset: u64,
    pub frames: broadcast::Receiver<ShellFrame>,

    pub stopped: watch::Receiver<Option<ShellStopReason>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellStopReason {
    Closed,
    IdleReaped,
    OwnerRevoked,
    DaemonShutdown,
    ChildExited,
}

impl ShellStopReason {

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::IdleReaped => "idle_reaped",
            Self::OwnerRevoked => "owner_revoked",
            Self::DaemonShutdown => "daemon_shutdown",
            Self::ChildExited => "child_exited",
        }
    }
}

impl std::fmt::Display for ShellStopReason {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}


#[cfg(feature = "local-exec")]
mod live {
    use std::collections::{HashMap, VecDeque};
    use std::io::{Read, Write};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use tokio::sync::{broadcast, watch};

    use super::{
        SHELL_DEFAULT_COLS, SHELL_DEFAULT_ROWS, SHELL_REPLAY_CAP, SHELL_VIEWER_CAPACITY,
        ShellAttach, ShellFrame, ShellInfo, ShellOpen, ShellStopReason,
    };

    #[derive(Clone, Default)]
    pub struct ShellRegistry {
        shells: Arc<Mutex<HashMap<String, Arc<LiveShell>>>>,
    }

    struct LiveShell {
        id: String,
        owner_instance_key: String,
        shell: String,
        cwd: String,
        pid: u32,

        control: Mutex<qaqh_tools::pty::SpawnedSession>,
        stdin: Mutex<Box<dyn Write + Send>>,

        reader: Mutex<Option<Box<dyn Read + Send>>>,
        output: Mutex<OutputRing>,
        frames: broadcast::Sender<ShellFrame>,

        stopped: watch::Sender<Option<ShellStopReason>>,
        last_activity: Mutex<Instant>,
        alive: std::sync::atomic::AtomicBool,

        geometry: Mutex<(u16, u16)>,
    }

    struct OutputRing {
        bytes: VecDeque<u8>,
        total: u64,
    }

    impl OutputRing {
        fn new() -> Self {
            Self { bytes: VecDeque::new(), total: 0 }
        }

        fn push(&mut self, chunk: &[u8]) {
            self.bytes.extend(chunk);
            self.total += chunk.len() as u64;
            while self.bytes.len() > SHELL_REPLAY_CAP {
                self.bytes.pop_front();
            }
        }

        fn tail_from(&self, from_offset: u64) -> Vec<u8> {
            let oldest = self.total.saturating_sub(self.bytes.len() as u64);
            let start = from_offset.saturating_sub(oldest).min(self.bytes.len() as u64) as usize;
            self.bytes.range(start..).copied().collect()
        }
    }

    impl ShellRegistry {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn open(&self, owner_instance_key: &str, request: ShellOpen) -> Result<ShellInfo, String> {
            let cols = request.cols.unwrap_or(SHELL_DEFAULT_COLS);
            let rows = request.rows.unwrap_or(SHELL_DEFAULT_ROWS);

            let (argv, shell_label) = match request.shell.as_deref() {
                None => default_shell_argv(),
                Some(name) => qaqh_tools::process::exec::user_shell_argv(name)
                    .ok_or_else(|| format!("qaqh-shell: unknown shell name: {name}"))?,
            };
            let cwd = resolve_cwd(request.cwd.as_deref())?;

            let mut spec = qaqh_tools::pty::SessionSpec::new(argv);
            spec.cols = cols;
            spec.rows = rows;
            spec.cwd = Some(cwd.clone());
            spec.env = std::env::vars().collect();

            let session = qaqh_tools::pty::spawn_pty(&spec).map_err(|error| error.to_string())?;
            let (io, control) = session.into_parts();
            let id = format!("shell_{}", crate::generate_ulid());
            let pid = control.pid;
            let (frames, _) = broadcast::channel(SHELL_VIEWER_CAPACITY);
            let (stopped, _) = watch::channel(None);
            let shell = Arc::new(LiveShell {
                id: id.clone(),
                owner_instance_key: owner_instance_key.to_string(),
                shell: shell_label.clone(),
                cwd: cwd.display().to_string(),
                pid,
                control: Mutex::new(control),
                stdin: Mutex::new(io.writer),
                reader: Mutex::new(Some(io.reader)),
                output: Mutex::new(OutputRing::new()),
                frames,
                stopped,
                last_activity: Mutex::new(Instant::now()),
                alive: std::sync::atomic::AtomicBool::new(true),
                geometry: Mutex::new((cols, rows)),
            });

            if let Err(error) = spawn_output_watchers(Arc::clone(&shell), self.clone()) {
                let mut control = shell.control.lock().unwrap_or_else(|e| e.into_inner());
                let _ = control.kill_group();

                control.close_terminal();
                drop(control);
                let _ = shell.mark_stopped(ShellStopReason::DaemonShutdown);
                return Err(format!("qaqh-shell: output watchers failed to start: {error}"));
            }
            self.shells
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.clone(), Arc::clone(&shell));
            log::info!(
                "[shell] open {} pid={} shell={} cwd={} geometry={}x{}",
                shell.id,
                shell.pid,
                shell.shell,
                shell.cwd,
                cols,
                rows
            );
            Ok(shell.info())
        }

        pub fn attach(
            &self,
            owner_instance_key: &str,
            id: &str,
            from_offset: u64,
        ) -> Result<ShellAttach, String> {
            let shell = self.find_owned(owner_instance_key, id)?;
            shell.touch();
            let frames = shell.frames.subscribe();

            let stopped = shell.stopped.subscribe();
            let (replay, start, next_offset) = {
                let output = shell.output.lock().unwrap_or_else(|e| e.into_inner());
                let oldest = output.total.saturating_sub(output.bytes.len() as u64);
                (output.tail_from(from_offset), from_offset.max(oldest), output.total)
            };
            Ok(ShellAttach {
                info: shell.info(),
                replay,
                from_offset: start,
                next_offset,
                frames,
                stopped,
            })
        }

        pub fn write(&self, owner_instance_key: &str, id: &str, bytes: &[u8]) -> Result<usize, String> {
            let shell = self.find_owned(owner_instance_key, id)?;
            shell.touch();
            let mut stdin = shell.stdin.lock().unwrap_or_else(|e| e.into_inner());
            stdin.write_all(bytes).map_err(|error| error.to_string())?;
            stdin.flush().map_err(|error| error.to_string())?;
            Ok(bytes.len())
        }

        pub fn resize(
            &self,
            owner_instance_key: &str,
            id: &str,
            cols: u16,
            rows: u16,
        ) -> Result<(u16, u16), String> {
            let shell = self.find_owned(owner_instance_key, id)?;
            shell.touch();
            let control = shell.control.lock().unwrap_or_else(|e| e.into_inner());
            control.resize(cols, rows).map_err(|error| error.to_string())?;
            let (cols, rows) = control.terminal_size().map_err(|error| error.to_string())?;
            drop(control);
            *shell.geometry.lock().unwrap_or_else(|e| e.into_inner()) = (cols, rows);

            Ok((cols, rows))
        }

        pub fn list(&self, owner_instance_key: &str) -> Vec<ShellInfo> {
            let mut infos: Vec<ShellInfo> = self
                .shells
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .filter(|shell| shell.owner_instance_key == owner_instance_key)
                .map(|shell| shell.info())
                .collect();
            infos.sort_by(|a, b| a.id.cmp(&b.id));
            infos
        }

        pub fn close(&self, owner_instance_key: &str, id: &str) -> Result<ShellStopReason, String> {
            let shell = self.find_owned(owner_instance_key, id)?;
            self.stop_one(&shell, ShellStopReason::Closed)
        }

        pub fn shutdown_owner(&self, owner_instance_key: &str) -> usize {
            let victims: Vec<Arc<LiveShell>> = self
                .shells
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .filter(|shell| shell.owner_instance_key == owner_instance_key)
                .cloned()
                .collect();
            let count = victims.len();
            for shell in victims {
                let _ = self.stop_one(&shell, ShellStopReason::OwnerRevoked);
            }
            count
        }

        pub fn shutdown_all(&self) -> usize {
            let victims: Vec<Arc<LiveShell>> =
                self.shells.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
            let count = victims.len();
            for shell in victims {
                let _ = self.stop_one(&shell, ShellStopReason::DaemonShutdown);
            }
            count
        }

        pub fn sweep_idle(&self, ttl_secs: u64) -> Vec<String> {
            if ttl_secs == 0 {
                return Vec::new();
            }
            let ttl = std::time::Duration::from_secs(ttl_secs);
            let victims: Vec<Arc<LiveShell>> = self
                .shells
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .filter(|shell| {
                    let unwatched = shell.frames.receiver_count() == 0;
                    let idle = shell
                        .last_activity
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .elapsed()
                        >= ttl;
                    unwatched && idle
                })
                .cloned()
                .collect();
            let ids: Vec<String> = victims.iter().map(|shell| shell.id.clone()).collect();
            for shell in victims {
                let _ = self.stop_one(&shell, ShellStopReason::IdleReaped);
            }
            ids
        }

        fn find_owned(&self, owner_instance_key: &str, id: &str) -> Result<Arc<LiveShell>, String> {
            let found = self
                .shells
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(id)
                .cloned();
            match found {
                Some(shell) if shell.owner_instance_key == owner_instance_key => Ok(shell),
                _ => Err(format!(
                    "qaqh-shell: no such shell for this caller: {id}"
                )),
            }
        }

        fn stop_one(&self, shell: &Arc<LiveShell>, reason: ShellStopReason) -> Result<ShellStopReason, String> {

            self.shells.lock().unwrap_or_else(|e| e.into_inner()).remove(&shell.id);

            let (reason, won) = shell.mark_stopped(reason);
            if !won {
                log::info!(
                    "[shell] stop {} pid={} skipped: 已由 {reason} 终止",
                    shell.id, shell.pid
                );
                return Ok(reason);
            }
            {
                let mut control = shell.control.lock().unwrap_or_else(|e| e.into_inner());
                let _ = control.kill_group();

                control.close_terminal();
            }

            log::info!("[shell] stopped {} pid={} reason={}", shell.id, shell.pid, reason.as_str());
            Ok(reason)
        }

        fn forget(&self, shell: &Arc<LiveShell>) {
            let mut shells = self.shells.lock().unwrap_or_else(|e| e.into_inner());
            if shells.get(&shell.id).is_some_and(|live| Arc::ptr_eq(live, shell)) {
                shells.remove(&shell.id);
            }
        }
    }

    impl LiveShell {

        fn mark_stopped(&self, reason: ShellStopReason) -> (ShellStopReason, bool) {
            let won = self.stopped.send_if_modified(|current| {
                if current.is_some() {
                    return false;
                }
                *current = Some(reason);
                true
            });
            if won {
                self.alive.store(false, std::sync::atomic::Ordering::Release);
            }
            let recorded = self.stop_reason().expect(
                "qaqh-shell: mark_stopped 之后 watch 里必有原因,读不到即为逻辑错",
            );
            (recorded, won)
        }

        fn stop_reason(&self) -> Option<ShellStopReason> {
            *self.stopped.borrow()
        }

        fn touch(&self) {
            *self.last_activity.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        }

        fn output_total(&self) -> u64 {
            self.output.lock().unwrap_or_else(|e| e.into_inner()).total
        }

        fn info(&self) -> ShellInfo {
            let control = self.control.lock().unwrap_or_else(|e| e.into_inner());
            let geometry = match control.terminal_size() {
                Ok(geometry) => {
                    *self.geometry.lock().unwrap_or_else(|e| e.into_inner()) = geometry;
                    geometry
                }

                Err(_) => *self.geometry.lock().unwrap_or_else(|e| e.into_inner()),
            };
            let (cols, rows) = geometry;
            drop(control);
            ShellInfo {
                id: self.id.clone(),
                pid: self.pid,
                shell: self.shell.clone(),
                cwd: self.cwd.clone(),
                cols,
                rows,
                alive: self.alive.load(std::sync::atomic::Ordering::Relaxed),
                output_offset: self.output_total(),
            }
        }
    }

    const SHELL_EXIT_POLL: std::time::Duration = std::time::Duration::from_millis(100);

    fn spawn_output_watchers(shell: Arc<LiveShell>, registry: ShellRegistry) -> std::io::Result<()> {
        spawn_read_pump(Arc::clone(&shell), registry.clone())?;
        let id = shell.id.clone();
        std::thread::Builder::new()
            .name(format!("shell-reap-{id}"))
            .spawn(move || {
                loop {
                    let exited = {
                        let mut control = shell.control.lock().unwrap_or_else(|e| e.into_inner());

                        match control.try_wait() {
                            Ok(Some(_)) | Err(_) => true,
                            Ok(None) => false,
                        }
                    };
                    if exited || !shell.alive.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                    // ALLOW-POLL: portable_pty Child 无阻塞且可取消的 wait，try_wait 是唯一跨平台退出巡检面
                    std::thread::sleep(SHELL_EXIT_POLL);
                }
                harvest_child_exit(&shell, &registry);

            })
            .map(|_| ())
    }

    fn spawn_read_pump(shell: Arc<LiveShell>, registry: ShellRegistry) -> std::io::Result<()> {
        let mut reader = shell
            .reader
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .expect("shell reader is taken exactly once, right after open");
        std::thread::Builder::new()
            .name(format!("shell-pump-{}", shell.id))
            .spawn(move || {
                let mut buffer = vec![0u8; 8 * 1024];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            let chunk = &buffer[..read];
                            let offset = {
                                let mut output = shell.output.lock().unwrap_or_else(|e| e.into_inner());
                                output.push(chunk);
                                output.total
                            };
                            let frame = ShellFrame { offset, bytes: Arc::from(chunk) };

                            let _ = shell.frames.send(frame);
                        }
                    }
                }

                harvest_child_exit(&shell, &registry);
            })
            .map(|_| ())
    }

    fn harvest_child_exit(shell: &Arc<LiveShell>, registry: &ShellRegistry) {
        let (reason, won) = shell.mark_stopped(ShellStopReason::ChildExited);
        if !won {
            log::info!("[shell] {} 已由 {reason} 收摊，本次不重复动手", shell.id);
            return;
        }

        registry.forget(shell);
        {
            let mut control = shell.control.lock().unwrap_or_else(|e| e.into_inner());
            let _ = control.try_wait();
            control.close_terminal();
        }
        log::info!("[shell] exited {} pid={} reason={}", shell.id, shell.pid, reason.as_str());
    }

    fn default_shell_argv() -> (Vec<String>, String) {
        if cfg!(windows) {
            return (vec!["powershell.exe".into(), "-NoLogo".into()], "powershell.exe".into());
        }
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into());
        (vec![shell.clone()], shell)
    }

    fn resolve_cwd(requested: Option<&str>) -> Result<PathBuf, String> {
        let path = match requested {
            Some(raw) if !raw.trim().is_empty() => PathBuf::from(raw),
            _ => home_dir(),
        };
        if !path.is_dir() {
            return Err(format!("qaqh-shell: cwd is not a directory: {}", path.display()));
        }
        Ok(path)
    }

    fn home_dir() -> PathBuf {
        std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."))
    }

}

#[cfg(feature = "local-exec")]
pub use live::ShellRegistry;

#[cfg(not(feature = "local-exec"))]
#[derive(Clone, Default)]
pub struct ShellRegistry;

#[cfg(not(feature = "local-exec"))]
impl ShellRegistry {
    const DISABLED_ERR: &'static str = "qaqh-shell: local PTY shells are disabled on this platform";

    pub fn new() -> Self { Self }
    pub fn open(&self, _owner_instance_key: &str, _request: ShellOpen) -> Result<ShellInfo, String> {
        Err(Self::DISABLED_ERR.to_string())
    }
    pub fn attach(&self, _owner_instance_key: &str, _id: &str, _from_offset: u64) -> Result<ShellAttach, String> {
        Err(Self::DISABLED_ERR.to_string())
    }
    pub fn write(&self, _owner_instance_key: &str, _id: &str, _bytes: &[u8]) -> Result<usize, String> {
        Err(Self::DISABLED_ERR.to_string())
    }
    pub fn resize(&self, _owner_instance_key: &str, _id: &str, _cols: u16, _rows: u16) -> Result<(u16, u16), String> {
        Err(Self::DISABLED_ERR.to_string())
    }
    pub fn list(&self, _owner_instance_key: &str) -> Vec<ShellInfo> { Vec::new() }
    pub fn close(&self, _owner_instance_key: &str, _id: &str) -> Result<ShellStopReason, String> {
        Err(Self::DISABLED_ERR.to_string())
    }
    pub fn shutdown_owner(&self, _owner_instance_key: &str) -> usize { 0 }
    pub fn shutdown_all(&self) -> usize { 0 }
    pub fn sweep_idle(&self, _ttl_secs: u64) -> Vec<String> { Vec::new() }
}

mod types;

pub use types::{ShellCloseResult, ShellListResult, ShellOpenParams, ShellView};

#[cfg(all(test, feature = "local-exec"))]
mod tests;
