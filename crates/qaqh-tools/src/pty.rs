// os 级直调（libc / Job Object / 控制台事件）在本文件是必要手段：crate 根级
// lint 为 deny(unsafe_code)，此处精确放开到本文件。
#![allow(unsafe_code)]

#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {

    Pty,

    Pipe,
}

#[derive(Debug, Clone)]
pub struct SessionSpec {
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: Option<PathBuf>,

    pub cols: u16,

    pub rows: u16,
}

impl SessionSpec {
    pub fn new(argv: Vec<String>) -> Self {
        Self {
            argv,
            env: Vec::new(),
            cwd: None,
            cols: 80,
            rows: 24,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionExit {
    pub code: Option<i32>,
}

pub struct SessionIo {
    pub reader: Box<dyn std::io::Read + Send>,
    pub writer: Box<dyn std::io::Write + Send>,
}

pub struct SplitPipeIo {
    pub stdout: Box<dyn std::io::Read + Send>,
    pub stderr: Box<dyn std::io::Read + Send>,
    pub writer: Box<dyn std::io::Write + Send>,
}

pub struct SpawnedSession {
    pub pid: u32,
    pub kind: SessionKind,
    pub reader: Box<dyn std::io::Read + Send>,
    pub writer: Box<dyn std::io::Write + Send>,
    inner: SessionInner,
}

enum SessionInner {
    #[cfg(any(unix, windows))]
    Pty {
        child: Box<dyn portable_pty::Child + Send + Sync>,
        killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
        #[cfg(windows)]
        interrupt_writer: std::sync::Arc<std::sync::Mutex<Box<dyn std::io::Write + Send>>>,

        #[cfg(windows)]
        master: Option<Box<dyn portable_pty::MasterPty + Send>>,
        #[cfg(unix)]
        master_fd: OwnedFd,
    },
    #[cfg(unix)]
    Pipe { child: std::process::Child },
    #[cfg(not(unix))]
    #[allow(dead_code)]
    Unsupported,
}

#[cfg(windows)]
struct SharedPtyWriter(std::sync::Arc<std::sync::Mutex<Box<dyn std::io::Write + Send>>>);

#[cfg(windows)]
impl std::io::Write for SharedPtyWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .flush()
    }
}

#[cfg(windows)]
const CONHOST_DSR_QUERY: &[u8] = b"\x1b[6n";
#[cfg(windows)]
const CONHOST_DSR_RESPONSE: &[u8] = b"\x1b[1;1R";

#[cfg(windows)]
fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(windows)]
struct DsrRespondingReader {
    inner: Box<dyn std::io::Read + Send>,
    writer: SharedPtyWriter,
    pending: Vec<u8>,
}

#[cfg(windows)]
impl DsrRespondingReader {
    fn respond_to_dsr_queries(&mut self) {
        while let Some(position) = find_subsequence(&self.pending, CONHOST_DSR_QUERY) {
            self.pending.drain(..position + CONHOST_DSR_QUERY.len());

            let _ = std::io::Write::write_all(&mut self.writer, CONHOST_DSR_RESPONSE);
            let _ = std::io::Write::flush(&mut self.writer);
        }
    }

    fn trailing_partial_prefix(&self) -> usize {
        for keep in (0..CONHOST_DSR_QUERY.len()).rev() {
            if self.pending.ends_with(&CONHOST_DSR_QUERY[..keep]) {
                return keep;
            }
        }
        0
    }
}

#[cfg(windows)]
impl std::io::Read for DsrRespondingReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            self.respond_to_dsr_queries();
            if !self.pending.is_empty() {
                let deliverable = self.pending.len() - self.trailing_partial_prefix();
                if deliverable > 0 {
                    let count = deliverable.min(buffer.len());
                    buffer[..count].copy_from_slice(&self.pending[..count]);
                    self.pending.drain(..count);
                    return Ok(count);
                }
            }
            let mut scratch = [0u8; 8192];
            match self.inner.read(&mut scratch) {
                Ok(0) => return Ok(0),
                Ok(count) => self.pending.extend_from_slice(&scratch[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl std::fmt::Debug for SpawnedSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpawnedSession")
            .field("pid", &self.pid)
            .field("kind", &self.kind)
            .finish()
    }
}

impl SpawnedSession {

    pub fn into_parts(mut self) -> (SessionIo, SpawnedSession) {
        let reader = std::mem::replace(&mut self.reader, Box::new(std::io::empty()));
        let writer = std::mem::replace(&mut self.writer, Box::new(std::io::sink()));
        (SessionIo { reader, writer }, self)
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<SessionExit>> {
        match &mut self.inner {
            #[cfg(any(unix, windows))]
            SessionInner::Pty { child, .. } => {
                Ok(child.try_wait()?.map(|status| pty_exit_of(&status)))
            }
            #[cfg(unix)]
            SessionInner::Pipe { child } => Ok(child.try_wait()?.map(|status| SessionExit {
                code: status.code(),
            })),
            #[cfg(not(unix))]
            SessionInner::Unsupported => Err(std::io::Error::other(
                "qaqh-pty: legacy session backend is not implemented on this platform",
            )),
        }
    }

    pub fn wait(&mut self) -> std::io::Result<SessionExit> {
        wait_session(self)
    }

    pub fn interrupt(&mut self) -> std::io::Result<()> {
        interrupt_session(self)
    }

    pub fn kill_group(&mut self) -> std::io::Result<()> {
        kill_session_group(self)
    }

    pub fn set_pty_writer_nonblocking(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        if let SessionInner::Pty { master_fd, .. } = &self.inner {
            let fd = master_fd.as_raw_fd();
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if flags & libc::O_NONBLOCK != 0 {
                return Ok(());
            }
            if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
                return Err(std::io::Error::last_os_error());
            }
            return Ok(());
        }
        #[cfg(windows)]
        if let SessionInner::Pty { .. } = &self.inner {
            return Ok(());
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "qaqh-pty: nonblocking master is only available for PTY sessions",
        ))
    }

    pub fn close_terminal(&mut self) {
        #[cfg(windows)]
        if let SessionInner::Pty { master, .. } = &mut self.inner {
            *master = None;
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()> {
        if cols < 2 || rows < 2 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "qaqh-pty: terminal geometry must be at least 2x2",
            ));
        }
        match &self.inner {
            #[cfg(windows)]
            SessionInner::Pty { master, .. } => {
                let Some(master) = master.as_ref() else {
                    return Err(std::io::Error::other(
                        "qaqh-pty: ConPTY master already closed (terminal reaped)",
                    ));
                };
                master
                    .resize(portable_pty::PtySize {
                        rows,
                        cols,
                        pixel_width: 0,
                        pixel_height: 0,
                    })
                    .map_err(anyhow_to_io)
            }
            #[cfg(unix)]
            SessionInner::Pty { master_fd, .. } => {
                let winsize = libc::winsize {
                    ws_row: rows,
                    ws_col: cols,
                    ws_xpixel: 0,
                    ws_ypixel: 0,
                };

                if unsafe { libc::ioctl(master_fd.as_raw_fd(), libc::TIOCSWINSZ as _, &winsize) }
                    == -1
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            }
            _ => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "qaqh-pty: terminal geometry only exists for PTY sessions",
            )),
        }
    }

    pub fn terminal_size(&self) -> std::io::Result<(u16, u16)> {
        match &self.inner {
            #[cfg(windows)]
            SessionInner::Pty { master, .. } => {
                let Some(master) = master.as_ref() else {
                    return Err(std::io::Error::other(
                        "qaqh-pty: ConPTY master already closed (terminal reaped)",
                    ));
                };
                let size = master.get_size().map_err(anyhow_to_io)?;
                Ok((size.cols, size.rows))
            }
            #[cfg(unix)]
            SessionInner::Pty { master_fd, .. } => {
                let mut winsize: libc::winsize = unsafe { std::mem::zeroed() };

                if unsafe {
                    libc::ioctl(
                        master_fd.as_raw_fd(),
                        libc::TIOCGWINSZ as _,
                        &mut winsize as *mut libc::winsize,
                    )
                } == -1
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok((winsize.ws_col, winsize.ws_row))
            }
            _ => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "qaqh-pty: terminal geometry only exists for PTY sessions",
            )),
        }
    }
}

#[cfg(unix)]
pub struct SpawnedPipeSession {
    pub pid: u32,
    pub stdout: Box<dyn std::io::Read + Send>,
    pub stderr: Box<dyn std::io::Read + Send>,
    pub writer: Box<dyn std::io::Write + Send>,
    child: std::process::Child,
}

#[cfg(windows)]
pub struct SpawnedPipeSession {
    pub pid: u32,
    pub stdout: Box<dyn std::io::Read + Send>,
    pub stderr: Box<dyn std::io::Read + Send>,
    pub writer: Box<dyn std::io::Write + Send>,
    child: std::process::Child,
}

#[cfg(not(any(unix, windows)))]
pub struct SpawnedPipeSession;

#[cfg(unix)]
impl std::fmt::Debug for SpawnedPipeSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpawnedPipeSession")
            .field("pid", &self.pid)
            .finish()
    }
}

#[cfg(unix)]
impl SpawnedPipeSession {

    pub fn into_parts(mut self) -> (SplitPipeIo, Self) {
        let stdout = std::mem::replace(&mut self.stdout, Box::new(std::io::empty()));
        let stderr = std::mem::replace(&mut self.stderr, Box::new(std::io::empty()));
        let writer = std::mem::replace(&mut self.writer, Box::new(std::io::sink()));
        (
            SplitPipeIo {
                stdout,
                stderr,
                writer,
            },
            self,
        )
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<SessionExit>> {
        Ok(self.child.try_wait()?.map(|status| SessionExit {
            code: status.code(),
        }))
    }

    pub fn wait(&mut self) -> std::io::Result<SessionExit> {
        let status = self.child.wait()?;
        Ok(SessionExit {
            code: status.code(),
        })
    }

    pub fn interrupt(&mut self) -> std::io::Result<()> {
        signal_group(self.pid, libc::SIGINT)
    }

    pub fn kill_group(&mut self) -> std::io::Result<()> {
        signal_group(self.pid, libc::SIGKILL)
    }
}

#[cfg(windows)]
impl std::fmt::Debug for SpawnedPipeSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpawnedPipeSession")
            .field("pid", &self.pid)
            .finish()
    }
}

#[cfg(windows)]
impl SpawnedPipeSession {
    pub fn into_parts(mut self) -> (SplitPipeIo, Self) {
        let stdout = std::mem::replace(&mut self.stdout, Box::new(std::io::empty()));
        let stderr = std::mem::replace(&mut self.stderr, Box::new(std::io::empty()));
        let writer = std::mem::replace(&mut self.writer, Box::new(std::io::sink()));
        (
            SplitPipeIo {
                stdout,
                stderr,
                writer,
            },
            self,
        )
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<SessionExit>> {
        Ok(self.child.try_wait()?.map(|status| SessionExit {
            code: status.code(),
        }))
    }

    pub fn wait(&mut self) -> std::io::Result<SessionExit> {
        let status = self.child.wait()?;
        Ok(SessionExit {
            code: status.code(),
        })
    }

    pub fn interrupt(&mut self) -> std::io::Result<()> {
        const CTRL_BREAK_EVENT: u32 = 1;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GenerateConsoleCtrlEvent(ctrl_event: u32, process_group_id: u32) -> i32;
        }

        let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, self.pid) };
        if sent != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    pub fn kill_group(&mut self) -> std::io::Result<()> {
        kill_windows_process_tree(self.pid).or_else(|_| self.child.kill())
    }
}

pub fn wait_session(session: &mut SpawnedSession) -> std::io::Result<SessionExit> {
    match &mut session.inner {
        #[cfg(any(unix, windows))]
        SessionInner::Pty { child, .. } => {
            let status = child.wait()?;
            Ok(pty_exit_of(&status))
        }
        #[cfg(unix)]
        SessionInner::Pipe { child } => {
            let status = child.wait()?;
            Ok(SessionExit {
                code: status.code(),
            })
        }
        #[cfg(not(unix))]
        SessionInner::Unsupported => Err(std::io::Error::other(
            "qaqh-pty: legacy session backend is not implemented on this platform",
        )),
    }
}

#[cfg(unix)]
fn pty_exit_of(status: &portable_pty::ExitStatus) -> SessionExit {

    let code = if status.signal().is_some() {
        None
    } else {
        Some(status.exit_code() as i32)
    };
    SessionExit { code }
}

#[cfg(windows)]
fn pty_exit_of(status: &portable_pty::ExitStatus) -> SessionExit {

    SessionExit {
        code: Some(status.exit_code() as i32),
    }
}

pub fn interrupt_session(session: &mut SpawnedSession) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        signal_group(session.pid, libc::SIGINT)?;
        if let SessionInner::Pty { killer, .. } = &mut session.inner {

            let _ = killer.kill();
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        match &mut session.inner {
            SessionInner::Pty {
                interrupt_writer, ..
            } => {
                let mut writer = match interrupt_writer.try_lock() {
                    Ok(writer) => writer,
                    Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::WouldBlock,
                            "PTY input is busy while sending Ctrl-C",
                        ));
                    }
                };
                std::io::Write::write_all(&mut **writer, &[0x03])
            }
            SessionInner::Unsupported => Err(std::io::Error::other(
                "qaqh-pty: legacy session backend is not implemented on this platform",
            )),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = session;
        Err(std::io::Error::other(
            "qaqh-pty: interrupt is not supported on this platform yet",
        ))
    }
}

pub fn kill_session_group(session: &mut SpawnedSession) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        signal_group(session.pid, libc::SIGKILL)?;
        if let SessionInner::Pty { killer, .. } = &mut session.inner {
            let _ = killer.kill();
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        match &mut session.inner {
            SessionInner::Pty { killer, master, .. } => {
                let result = kill_windows_process_tree(session.pid).or_else(|_| killer.kill());

                *master = None;
                result
            }
            SessionInner::Unsupported => Err(std::io::Error::other(
                "qaqh-pty: legacy session backend is not implemented on this platform",
            )),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = session;
        Err(std::io::Error::other(
            "qaqh-pty: kill is not supported on this platform yet",
        ))
    }
}

#[cfg(windows)]
fn kill_windows_process_tree(pid: u32) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "taskkill failed with status {status}"
        )))
    }
}

#[cfg(unix)]
fn signal_group(pid: u32, sig: i32) -> std::io::Result<()> {

    let rc = unsafe { libc::kill(-(pid as libc::pid_t), sig) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::ESRCH) || err.kind() == std::io::ErrorKind::NotFound {

        return Ok(());
    }
    Err(err)
}

#[cfg(any(unix, windows))]
fn anyhow_to_io(error: anyhow::Error) -> std::io::Error {
    std::io::Error::other(error.to_string())
}

#[cfg(unix)]
fn duplicate_owned_fd(fd: RawFd) -> std::io::Result<OwnedFd> {
    let duplicate = unsafe { libc::dup(fd) };
    if duplicate == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(duplicate) })
}

#[cfg(unix)]
struct PollingPtyReader {
    reader: Box<dyn std::io::Read + Send>,
    poll_fd: OwnedFd,
}

#[cfg(unix)]
impl std::io::Read for PollingPtyReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            let mut descriptor = libc::pollfd {
                fd: self.poll_fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut descriptor, 1, -1) };
            if ready == -1 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }

            let terminal =
                descriptor.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0;
            match self.reader.read(buffer) {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && terminal => {
                    return Ok(0);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                result => return result,
            }
        }
    }
}

#[cfg(any(unix, windows))]
pub fn spawn_pty(spec: &SessionSpec) -> std::io::Result<SpawnedSession> {
    if spec.argv.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "qaqh-pty: empty argv",
        ));
    }
    let system = portable_pty::native_pty_system();
    let pair = system
        .openpty(portable_pty::PtySize {
            rows: spec.rows,
            cols: spec.cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(anyhow_to_io)?;
    #[cfg(unix)]
    let master_raw_fd = pair
        .master
        .as_raw_fd()
        .ok_or_else(|| std::io::Error::other("portable-pty master has no raw fd"))?;
    #[cfg(unix)]

    let master_fd = duplicate_owned_fd(master_raw_fd)?;
    #[cfg(unix)]
    let reader_poll_fd = duplicate_owned_fd(master_raw_fd)?;

    let mut command = portable_pty::CommandBuilder::new(&spec.argv[0]);
    for arg in &spec.argv[1..] {
        command.arg(arg);
    }
    if let Some(cwd) = &spec.cwd {
        command.cwd(cwd);
    }

    command.env_clear();
    for (key, value) in &spec.env {
        command.env(key, value);
    }

    #[cfg(unix)]
    let reader: Box<dyn std::io::Read + Send> = Box::new(PollingPtyReader {
        reader: pair.master.try_clone_reader().map_err(anyhow_to_io)?,
        poll_fd: reader_poll_fd,
    });
    #[cfg(windows)]
    let reader = pair.master.try_clone_reader().map_err(anyhow_to_io)?;
    let raw_writer = pair.master.take_writer().map_err(anyhow_to_io)?;
    #[cfg(unix)]
    let writer = raw_writer;
    #[cfg(windows)]
    let (writer, interrupt_writer, reader) = {
        let shared_writer = std::sync::Arc::new(std::sync::Mutex::new(raw_writer));
        let interrupt_writer = std::sync::Arc::clone(&shared_writer);
        let reader = DsrRespondingReader {
            inner: reader,
            writer: SharedPtyWriter(std::sync::Arc::clone(&shared_writer)),
            pending: Vec::new(),
        };
        (
            Box::new(SharedPtyWriter(shared_writer)) as Box<dyn std::io::Write + Send>,
            interrupt_writer,
            Box::new(reader) as Box<dyn std::io::Read + Send>,
        )
    };
    let child = pair.slave.spawn_command(command).map_err(anyhow_to_io)?;
    let pid = child.process_id().unwrap_or_default();
    let killer = child.clone_killer();

    drop(pair.slave);

    Ok(SpawnedSession {
        pid,
        kind: SessionKind::Pty,
        reader,
        writer,
        inner: SessionInner::Pty {
            child,
            killer,
            #[cfg(windows)]
            master: Some(pair.master),
            #[cfg(windows)]
            interrupt_writer,
            #[cfg(unix)]
            master_fd,
        },
    })
}

#[cfg(unix)]
pub fn spawn_pipe(spec: &SessionSpec) -> std::io::Result<SpawnedSession> {
    use std::os::fd::FromRawFd;
    use std::process::{Command, Stdio};

    if spec.argv.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "qaqh-pty: empty argv",
        ));
    }
    let mut command = Command::new(&spec.argv[0]);
    command.args(&spec.argv[1..]);
    command.env_clear();
    command.envs(spec.env.iter().map(|(k, v)| (k, v)));
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }

    use std::os::unix::process::CommandExt as _;
    command.process_group(0);
    command.stdin(Stdio::piped());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());

    let mut child = command.spawn()?;

    let mut fds = [0 as libc::c_int; 2];

    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        let err = std::io::Error::last_os_error();
        let _ = child.kill();
        let _ = child.wait();
        return Err(err);
    }
    let (read_fd, write_fd) = (fds[0], fds[1]);

    let mut sources: Vec<Box<dyn std::io::Read + Send>> = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        sources.push(Box::new(stdout));
    }
    if let Some(stderr) = child.stderr.take() {
        sources.push(Box::new(stderr));
    }
    for source in sources {

        let write_dup = unsafe { libc::dup(write_fd) };
        if write_dup < 0 {
            let err = std::io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        std::thread::spawn(move || {

            let mut writer = unsafe { std::fs::File::from_raw_fd(write_dup) };
            let mut reader = source;
            let _ = std::io::copy(&mut reader, &mut writer);

        });
    }

    unsafe { libc::close(write_fd) };

    let reader = unsafe { std::fs::File::from_raw_fd(read_fd) };
    let writer = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("qaqh-pty: child stdin unavailable"))?;

    Ok(SpawnedSession {
        pid: child.id(),
        kind: SessionKind::Pipe,
        reader: Box::new(reader),
        writer: Box::new(writer),
        inner: SessionInner::Pipe { child },
    })
}

#[cfg(unix)]
pub fn spawn_pipe_split(spec: &SessionSpec) -> std::io::Result<SpawnedPipeSession> {
    use std::process::{Command, Stdio};

    if spec.argv.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "qaqh-pty: empty argv",
        ));
    }

    let mut command = Command::new(&spec.argv[0]);
    command.args(&spec.argv[1..]);
    command.env_clear();
    command.envs(spec.env.iter().map(|(key, value)| (key, value)));
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    use std::os::unix::process::CommandExt as _;
    command.process_group(0);
    command.stdin(Stdio::piped());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());

    let mut child = command.spawn()?;
    let pid = child.id();
    let stdout = child.stdout.take().expect("stdout is configured as piped");
    let stderr = child.stderr.take().expect("stderr is configured as piped");
    let writer = child.stdin.take().expect("stdin is configured as piped");

    Ok(SpawnedPipeSession {
        pid,
        stdout: Box::new(stdout),
        stderr: Box::new(stderr),
        writer: Box::new(writer),
        child,
    })
}

#[cfg(windows)]
pub fn spawn_pipe_split(spec: &SessionSpec) -> std::io::Result<SpawnedPipeSession> {
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};

    if spec.argv.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "qaqh-pty: empty argv",
        ));
    }

    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = Command::new(&spec.argv[0]);
    command
        .args(&spec.argv[1..])
        .env_clear()
        .envs(spec.env.iter().map(|(key, value)| (key, value)))
        .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }

    let mut child = command.spawn()?;
    let pid = child.id();
    let stdout = child.stdout.take().expect("stdout is configured as piped");
    let stderr = child.stderr.take().expect("stderr is configured as piped");
    let writer = child.stdin.take().expect("stdin is configured as piped");
    Ok(SpawnedPipeSession {
        pid,
        stdout: Box::new(stdout),
        stderr: Box::new(stderr),
        writer: Box::new(writer),
        child,
    })
}

#[cfg(any(unix, windows))]
pub fn spawn(spec: &SessionSpec) -> std::io::Result<SpawnedSession> {
    spawn_pty(spec)
}

#[cfg(not(any(unix, windows)))]
pub fn spawn(_spec: &SessionSpec) -> std::io::Result<SpawnedSession> {
    Err(std::io::Error::other(
        "qaqh-pty: PTY backend is not implemented on this platform yet (P3: ConPTY)",
    ))
}

#[cfg(not(any(unix, windows)))]
pub fn spawn_pty(_spec: &SessionSpec) -> std::io::Result<SpawnedSession> {
    spawn(_spec)
}

#[cfg(not(unix))]
pub fn spawn_pipe(_spec: &SessionSpec) -> std::io::Result<SpawnedSession> {
    Err(std::io::Error::other(
        "qaqh-pty: pipe backend is not implemented on this platform yet",
    ))
}

#[cfg(not(any(unix, windows)))]
pub fn spawn_pipe_split(_spec: &SessionSpec) -> std::io::Result<SpawnedPipeSession> {
    Err(std::io::Error::other(
        "qaqh-pty: split pipe backend is not implemented on this platform yet",
    ))
}
