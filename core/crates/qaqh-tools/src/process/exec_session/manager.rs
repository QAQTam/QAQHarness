
use std::collections::HashMap;
use std::io::{Read, Write};
#[cfg(windows)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use qaqh_protocol::{ExecOutputSource, ExecSessionState, ExecStopReason};
use qaqh_tool_core::{ExecSessionId, ToolCallOutcome, ToolCancellationReason, ToolInterruptionReason};

use super::capture::{Capture, ModelRead, OutputChunk, OutputSource};
use super::support::{failed_outcome, manager_error, now_ms, status_suffix};
pub use super::types::{
    ExecManagerError, ExecManagerErrorKind, ExecSessionPoll, ExecSessionPublisher,
    ExecSessionResult, ExecSessionStart, ExecSessionView, StopResult,
};
use super::types::{InterruptedReason, SessionTerminal, StopPending, report_state};

mod scope;

const SESSION_LIMIT: usize = 8;
const GLOBAL_LIMIT: usize = 32;
const TERMINAL_RETENTION: Duration = Duration::from_secs(60);
const OUTPUT_EOF_SETTLE: Duration = Duration::from_millis(500);
const PROCESS_WATCH_INTERVAL: Duration = Duration::from_millis(100);
const MAX_STDIN_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ExecSessionManager {
    inner: Arc<ManagerInner>,
}

#[derive(Default)]
struct ManagerInner {
    state: Mutex<ManagerState>,

    guard: Arc<super::resource_guard::ExecResourceGuard>,
}

impl std::fmt::Debug for ManagerInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagerInner")
            .field("state", &self.state)
            .finish()
    }
}

#[derive(Default)]
struct ManagerState {
    sessions: HashMap<String, Arc<ManagedSession>>,
    active_by_owner: HashMap<String, usize>,
    active_total: usize,
    shutting_down: bool,
}

impl std::fmt::Debug for ManagerState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagerState")
            .field("sessions", &self.sessions.len())
            .field("active_total", &self.active_total)
            .field("shutting_down", &self.shutting_down)
            .finish()
    }
}

struct ManagedSession {
    id: ExecSessionId,
    owner_session_id: String,
    origin_turn_id: String,
    origin_call_id: String,
    command: String,
    cwd: Option<String>,
    tty: bool,
    /// Input can be written even without a PTY (MXC piped sessions); decoupled
    /// from `tty`, which stays honest about whether a terminal is allocated.
    stdin_supported: bool,
    /// P1-5：发起时是否在沙箱外运行（提权命令或沙箱未启用）。
    unconfined: bool,
    started_at_ms: i64,
    publisher: Arc<dyn ExecSessionPublisher>,
    core: Mutex<SessionCore>,
    changed: Condvar,
    interaction: Mutex<()>,
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    #[cfg(windows)]
    input_write_in_flight: Arc<AtomicBool>,
    #[cfg(any(unix, windows))]
    process: Mutex<ProcessControl>,

    guard: Option<Arc<super::resource_guard::ExecResourceGuard>>,
}

struct SessionCore {
    capture: Capture,
    state: ExecSessionState,
    stop_reason: Option<StopPending>,
    stop_started: Option<Instant>,
    exit: Option<qaqh_tool_pty::SessionExit>,
    terminal: Option<SessionTerminal>,
    eof_sources: usize,
    expected_sources: usize,
    finalized: bool,
    active_slot_released: bool,
    finished_at_ms: Option<i64>,
    stream_dropped_bytes: u64,

    model_reflower: Option<crate::process::exec::truncate::ConptyReflower>,

    resource_oom: Option<super::resource_guard::OomKillFact>,
}

#[cfg(any(unix, windows))]
enum ProcessControl {
    #[cfg(any(unix, windows))]
    Pty(qaqh_tool_pty::SpawnedSession),
    Pipe(qaqh_tool_pty::SpawnedPipeSession),
    #[cfg(windows)]
    Mxc(crate::process::exec_session::mxc_session::MxcSession),
    #[cfg(windows)]
    IsoPty(crate::process::exec_session::iso_pty_session::IsoPtySession),
    Closed,
}

#[cfg(any(unix, windows))]
impl ProcessControl {
    fn is_closed(&self) -> bool {
        matches!(self, Self::Closed)
    }

    fn guard_pid(&self) -> Option<u32> {
        match self {
            #[cfg(any(unix, windows))]
            Self::Pty(process) => Some(process.pid),
            Self::Pipe(process) => Some(process.pid),
            #[cfg(windows)]
            Self::Mxc(_) | Self::IsoPty(_) => None,
            Self::Closed => None,
        }
    }

    /// Whether stdin can be written for this control. A PTY always accepts
    /// input; an MXC piped session accepts input even though `tty` is false.
    /// Plain unsandboxed pipes keep rejecting stdin input.
    fn stdin_supported(&self) -> bool {
        match self {
            #[cfg(any(unix, windows))]
            Self::Pty(_) => true,
            Self::Pipe(_) => false,
            #[cfg(windows)]
            Self::Mxc(_) | Self::IsoPty(_) => true,
            Self::Closed => false,
        }
    }

    /// `view.tty` must stay honest: an MXC piped session has no terminal even
    /// when `tty=true`, whereas an `IsoPty` session is a real ConPTY × PSEC.
    fn reports_tty(&self, requested: bool) -> bool {
        match self {
            #[cfg(windows)]
            Self::Mxc(_) => false,
            #[cfg(windows)]
            Self::IsoPty(_) => true,
            _ => requested,
        }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<qaqh_tool_pty::SessionExit>> {
        match self {
            #[cfg(any(unix, windows))]
            Self::Pty(process) => process.try_wait(),
            Self::Pipe(process) => process.try_wait(),
            #[cfg(windows)]
            Self::Mxc(process) => process.try_wait(),
            #[cfg(windows)]
            Self::IsoPty(process) => process.try_wait(),
            Self::Closed => Ok(None),
        }
    }

    fn interrupt(&mut self) -> std::io::Result<()> {
        match self {
            #[cfg(any(unix, windows))]
            Self::Pty(process) => process.interrupt(),
            Self::Pipe(process) => process.interrupt(),
            #[cfg(windows)]
            Self::Mxc(process) => process.interrupt(),
            #[cfg(windows)]
            Self::IsoPty(process) => process.interrupt(),
            Self::Closed => Ok(()),
        }
    }

    fn kill_group(&mut self) -> std::io::Result<()> {
        match self {
            #[cfg(any(unix, windows))]
            Self::Pty(process) => process.kill_group(),
            Self::Pipe(process) => process.kill_group(),
            #[cfg(windows)]
            Self::Mxc(process) => process.kill_group(),
            #[cfg(windows)]
            Self::IsoPty(process) => process.kill_group(),
            Self::Closed => Ok(()),
        }
    }

    fn close_terminal(&mut self) {
        match self {
            #[cfg(any(unix, windows))]
            Self::Pty(process) => process.close_terminal(),
            Self::Pipe(_) => {}
            #[cfg(windows)]
            Self::Mxc(_) => {}
            #[cfg(windows)]
            Self::IsoPty(process) => process.close_terminal(),
            Self::Closed => {}
        }
    }
}

impl ExecSessionManager {
    pub fn new() -> Self {
        let manager = Self {
            inner: Arc::new(ManagerInner {
                state: Mutex::default(),
                guard: Arc::new(super::resource_guard::ExecResourceGuard::default()),
            }),
        };
        let weak = Arc::downgrade(&manager.inner);
        std::thread::Builder::new()
            .name("exec-session-retention".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(30)); // ALLOW-POLL: exec 会话保留线程按 30s 周期回收空闲会话，无外部唤醒源
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    reap_expired(&inner);
                }
            })
            .expect("start execution session retention worker");
        manager
    }

    pub fn update_resource_guard(&self, config: super::resource_guard::ResourceGuardConfig) {
        self.inner.guard.update_config(config);
    }

    pub fn start(
        &self,
        request: ExecSessionStart,
        publisher: Arc<dyn ExecSessionPublisher>,
    ) -> Result<ExecSessionResult, ExecManagerError> {
        #[cfg(any(unix, windows))]
        {
            self.start_platform(request, publisher)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (request, publisher);
            Err(manager_error(
                ExecManagerErrorKind::Spawn,
                "execution sessions require the split pipe backend on this platform".into(),
                0,
            ))
        }
    }

    #[cfg(any(unix, windows))]
    fn start_platform(
        &self,
        request: ExecSessionStart,
        publisher: Arc<dyn ExecSessionPublisher>,
    ) -> Result<ExecSessionResult, ExecManagerError> {
        self.reserve(&request.owner_session_id)?;
        let timeout_ms = request.timeout_ms;
        let yield_time_ms = request.yield_time_ms;
        let max_output_bytes = request.max_output_bytes;
        let cancellation = Arc::clone(&request.cancellation);
        let id = ExecSessionId::new(format!("execs_{}", ulid::Ulid::generate()));
        // P1-5：会话一旦在沙箱外启动，后续 write_stdin 必须知道它不属于普通执行授权。
        let unconfined = !request
            .sandbox_spec
            .as_ref()
            .is_some_and(|spec| spec.enabled);

        #[allow(unused_mut)] let (argv, mut guard_unit) = self.inner.guard.wrap_argv(id.as_str(), &request.argv);
        let build_spec = |argv: Vec<String>, wrapped: bool| qaqh_tool_pty::SessionSpec {
            argv,
            env: super::resource_guard::augment_child_env(request.env.clone(), wrapped),
            cwd: request.cwd.as_deref().map(std::path::PathBuf::from),
            cols: 160,
            rows: 24,
        };
        let spec_cols = 160u16;
        let spec = build_spec(argv, guard_unit.is_some());

        let spawned = {
            #[cfg(windows)]
            if let Some(sandbox_spec) = request
                .sandbox_spec
                .as_ref()
                .filter(|spec| spec.enabled)
            {
                let layered_attempt = if crate::process::exec_session::iso_pty_session::should_use_layered_pty(
                    request.tty,
                    sandbox_spec,
                ) {
                    match crate::process::exec_session::iso_pty_session::spawn_layered_pty_session(
                        &request.owner_session_id,
                        &request.argv,
                        &request.env,
                        request.cwd.as_deref(),
                        sandbox_spec,
                        spec_cols,
                        24,
                    ) {
                        Ok(parts) => Some(Ok((
                            ProcessControl::IsoPty(parts.session),
                            parts.stdin,
                            vec![(parts.stdout, OutputSource::Stdout)],
                            1usize,
                            true,
                        ))),
                        Err(err)
                            if sandbox_spec.backend
                                == qaqh_config_schema::policy::SandboxBackend::WindowsLayeredIsolationPsec =>
                        {
                            Some(Err(manager_error(
                                ExecManagerErrorKind::Spawn,
                                format!("spawn layered sandboxed PTY (IsolationSession×PSEC): {err}"),
                                0,
                            )))
                        }
                        Err(err) => {
                            log::warn!(
                                "[exec_session] layered ConPTY×PSEC spawn failed ({err}); falling back fail-closed to single-layer MXC pipes"
                            );
                            None
                        }
                    }
                } else {
                    None
                };
                match layered_attempt {
                    Some(result) => result,
                    None => crate::process::exec_session::mxc_session::spawn_piped_session(
                        &request.argv,
                        &request.env,
                        request.cwd.as_deref(),
                        sandbox_spec,
                        &request.origin_call_id,
                    )
                    .map(|parts| {
                        let writer: Box<dyn Write + Send> = parts.stdin;
                        let readers: Vec<(Box<dyn Read + Send>, OutputSource)> = vec![
                            (parts.stdout, OutputSource::Stdout),
                            (parts.stderr, OutputSource::Stderr),
                        ];
                        (ProcessControl::Mxc(parts.session), writer, readers, 2, false)
                    })
                    .map_err(|error| {
                        manager_error(
                            ExecManagerErrorKind::Spawn,
                            format!("spawn sandboxed command (MXC): {}", error.summary()),
                            0,
                        )
                    }),
                }
            } else {
                spawn_pty_or_pipe(request.tty, &spec)
            }
            #[cfg(not(windows))]
            {
                match spawn_pty_or_pipe(request.tty, &spec) {
                    Ok(ok) => Ok(ok),
                    Err(error) if guard_unit.is_some() => {
                        log::warn!(
                            "[resource-guard] scope-wrapped spawn failed ({}); falling back to unwrapped argv",
                            error.message
                        );
                        guard_unit = None;
                        let fallback_spec = build_spec(request.argv.clone(), false);
                        spawn_pty_or_pipe(request.tty, &fallback_spec)
                    }
                    Err(error) => Err(error),
                }
            }
        };
        let (process, writer, readers, expected_sources, uses_conpty_reflower) = match spawned {
            Ok(parts) => parts,
            Err(error) => {
                self.release_reservation(&request.owner_session_id);
                return Err(error);
            }
        };
        let stdin_supported = process.stdin_supported();
        let reported_tty = process.reports_tty(request.tty);

        let session = Arc::new(ManagedSession {
            id: id.clone(),
            owner_session_id: request.owner_session_id.clone(),
            origin_turn_id: request.origin_turn_id,
            origin_call_id: request.origin_call_id,
            command: request.command,
            cwd: request.cwd,
            tty: reported_tty,
            stdin_supported,
            unconfined,
            started_at_ms: now_ms(),
            publisher,
            core: Mutex::new(SessionCore {
                capture: Capture::default(),
                state: ExecSessionState::Running,
                stop_reason: None,
                stop_started: None,
                exit: None,
                terminal: None,
                eof_sources: 0,
                expected_sources,
                finalized: false,
                active_slot_released: false,
                finished_at_ms: None,
                stream_dropped_bytes: 0,
                model_reflower: uses_conpty_reflower
                    .then(|| crate::process::exec::truncate::ConptyReflower::new(spec_cols)),
                resource_oom: None,
            }),
            changed: Condvar::new(),
            interaction: Mutex::new(()),
            writer: Arc::new(Mutex::new(Some(writer))),
            #[cfg(windows)]
            input_write_in_flight: Arc::new(AtomicBool::new(false)),
            process: Mutex::new(process),
            guard: Some(Arc::clone(&self.inner.guard)),
        });

        {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.sessions.insert(id.to_string(), Arc::clone(&session));
        }

        let guard_pid = session.process.lock().unwrap_or_else(|e| e.into_inner()).guard_pid();
        self.inner.guard.attach_after_spawn(id.as_str(), guard_pid, guard_unit);
        session.publisher.upsert(session.view());

        for (reader, source) in readers {
            spawn_reader(Arc::clone(&session), reader, source);
        }
        let manager = Arc::clone(&self.inner);
        let watcher_session = Arc::clone(&session);
        let watcher = std::thread::Builder::new()
            .name(format!("exec-watch-{}", id.as_str()))
            .spawn(move || watch_process(manager, watcher_session, timeout_ms));
        if let Err(error) = watcher {
            log::error!("exec session {} watcher failed to start: {error}", id);
            self.request_stop(&session, StopPending::Terminate);
            force_shutdown_finalize(Arc::clone(&self.inner), &session);
            return Ok(session.consume_result(max_output_bytes, true, None));
        }

        let yield_window = Duration::from_millis(yield_time_ms as u64);
        let _interaction = session
            .interaction
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Ok(wait_for_call(
            &session,
            Some(&self.inner.guard),
            yield_window,
            max_output_bytes,
            Some(&cancellation),
            true,
        ))
    }

    pub fn poll(&self, request: ExecSessionPoll) -> Result<ExecSessionResult, ExecManagerError> {
        let session = self.lookup(&request.owner_session_id, &request.exec_session_id)?;
        let _interaction = session
            .interaction
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        if request.chars.len() > MAX_STDIN_BYTES {
            return Err(manager_error(
                ExecManagerErrorKind::InputTooLarge,
                format!("stdin input exceeds {MAX_STDIN_BYTES} UTF-8 bytes"),
                0,
            ));
        }

        if !request.chars.is_empty() && request.chars == "\u{3}" {
            self.request_stop(&session, StopPending::Interrupt);
        } else if !request.chars.is_empty() {
            if !session.stdin_supported {
                return Err(manager_error(
                    ExecManagerErrorKind::InputUnsupported,
                    "stdin input is not supported by this execution session".into(),
                    0,
                ));
            }
            if session.is_finished() {
                return Ok(session.consume_result(request.max_output_bytes, false, None));
            }
            let bytes_written = write_input(&session, request.chars.as_bytes()).map_err(
                |(message, bytes_written)| {
                    manager_error(ExecManagerErrorKind::InputWrite, message, bytes_written)
                },
            )?;
            let result = wait_for_call(
                &session,
                Some(&self.inner.guard),
                Duration::from_millis(request.yield_time_ms as u64),
                request.max_output_bytes,
                Some(&request.cancellation),
                false,
            );
            return Ok(ExecSessionResult {
                input_bytes_written: Some(bytes_written),
                ..result
            });
        }

        if request.cancellation.load(Ordering::SeqCst) {
            return Ok(session.cancelled_without_consuming());
        }
        Ok(wait_for_call(
            &session,
            Some(&self.inner.guard),
            Duration::from_millis(request.yield_time_ms as u64),
            request.max_output_bytes,
            Some(&request.cancellation),
            false,
        ))
    }

    pub fn stop(
        &self,
        owner_session_id: &str,
        id: &ExecSessionId,
        reason: ExecStopReason,
    ) -> StopResult {
        let session = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.sessions.get(id.as_str()).cloned()
        };
        let Some(session) = session else {
            return StopResult::NotFound;
        };
        if session.owner_session_id != owner_session_id {
            return StopResult::NotFound;
        }
        if self.request_stop(&session, StopPending::from_public(reason)) {
            StopResult::StopRequested
        } else {
            StopResult::AlreadyFinished
        }
    }

    pub fn list(&self, owner_session_id: &str) -> Vec<ExecSessionView> {
        let sessions = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .sessions
                .values()
                .filter(|session| session.owner_session_id == owner_session_id)
                .cloned()
                .collect::<Vec<_>>()
        };
        sessions.into_iter().map(|session| session.view()).collect()
    }

    pub fn shutdown(&self) {
        let sessions = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.shutting_down = true;
            state.sessions.values().cloned().collect::<Vec<_>>()
        };
        self.stop_and_wait(&sessions, StopPending::Shutdown);
    }

    pub fn shutdown_session(&self, owner_session_id: &str) -> Result<(), String> {
        let sessions = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .sessions
            .values()
            .filter(|session| session.owner_session_id == owner_session_id)
            .cloned()
            .collect::<Vec<_>>();

        self.stop_and_wait(&sessions, StopPending::Shutdown);
        for session in &sessions {
            if session
                .core
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .exit
                .is_none()
            {
                return Err(format!(
                    "execution session {} exit is unconfirmed",
                    session.id
                ));
            }
        }
        self.inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .sessions
            .retain(|_, session| session.owner_session_id != owner_session_id);
        Ok(())
    }

    fn stop_and_wait(&self, sessions: &[Arc<ManagedSession>], reason: StopPending) {
        for session in sessions {
            self.request_stop(session, reason);
        }
        let shutdown_deadline = Instant::now() + Duration::from_secs(3);
        for session in sessions {
            let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
            while core.terminal.is_none() && Instant::now() < shutdown_deadline {
                let wait = shutdown_deadline.saturating_duration_since(Instant::now());
                let (next, _) = session
                    .changed
                    .wait_timeout(core, wait)
                    .unwrap_or_else(|e| e.into_inner());
                core = next;
            }
            #[cfg(any(unix, windows))]
            let needs_forced_finalize = core.terminal.is_none();
            drop(core);
            #[cfg(any(unix, windows))]
            if needs_forced_finalize {
                force_shutdown_finalize(Arc::clone(&self.inner), session);
            }
        }
    }

    fn reserve(&self, owner_session_id: &str) -> Result<(), ExecManagerError> {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutting_down {
            return Err(manager_error(
                ExecManagerErrorKind::Shutdown,
                "execution manager is shutting down".into(),
                0,
            ));
        }
        let owner_count = state
            .active_by_owner
            .get(owner_session_id)
            .copied()
            .unwrap_or(0);
        if owner_count >= SESSION_LIMIT || state.active_total >= GLOBAL_LIMIT {
            return Err(manager_error(
                ExecManagerErrorKind::QuotaExceeded,
                format!(
                    "execution session quota reached (session {owner_count}/{SESSION_LIMIT}, daemon {}/{GLOBAL_LIMIT})",
                    state.active_total
                ),
                0,
            ));
        }
        state.active_total += 1;
        *state
            .active_by_owner
            .entry(owner_session_id.to_string())
            .or_default() += 1;
        Ok(())
    }

    fn release_reservation(&self, owner_session_id: &str) {
        release_active(&self.inner, owner_session_id);
    }

    fn lookup(
        &self,
        owner_session_id: &str,
        id: &ExecSessionId,
    ) -> Result<Arc<ManagedSession>, ExecManagerError> {
        let session = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sessions
            .get(id.as_str())
            .cloned()
            .ok_or_else(|| {
                manager_error(
                    ExecManagerErrorKind::NotFound,
                    format!("execution session {id} not found"),
                    0,
                )
            })?;
        if session.owner_session_id != owner_session_id {
            return Err(manager_error(
                ExecManagerErrorKind::WrongOwner,
                "execution session belongs to a different conversation".into(),
                0,
            ));
        }
        Ok(session)
    }

    fn request_stop(&self, session: &Arc<ManagedSession>, reason: StopPending) -> bool {
        let (changed, accepted) = {
            let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
            if core.finalized || core.exit.is_some() {
                (false, false)
            } else if core.stop_reason.is_some() {
                (false, true)
            } else {

                core.stop_reason = Some(reason);
                core.stop_started = Some(Instant::now());
                (true, true)
            }
        };
        if !accepted {
            return false;
        }
        if changed {
            session.publisher.upsert(session.view());
        } else {
            return true;
        }
        #[cfg(any(unix, windows))]
        {
            let mut process = session.process.lock().unwrap_or_else(|e| e.into_inner());
            let result = match reason {
                StopPending::Interrupt | StopPending::TurnCancel => process.interrupt(),
                StopPending::Terminate | StopPending::Timeout | StopPending::Shutdown => {
                    process.kill_group()
                }
            };
            if let Err(error) = result {
                log::debug!("exec session {} stop signal: {error}", session.id);
            }
        }
        session.changed.notify_all();
        true
    }
}

impl ManagedSession {
    fn view(&self) -> ExecSessionView {
        let core = self.core.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = core.capture.snapshot();
        ExecSessionView {
            id: self.id.as_str().to_string(),
            owner_session_id: self.owner_session_id.clone(),
            origin_turn_id: Some(self.origin_turn_id.clone()),
            origin_call_id: Some(self.origin_call_id.clone()),
            state: core.state.clone(),
            tty: self.tty,
            command: self.command.clone(),
            cwd: self.cwd.clone(),
            started_at_ms: self.started_at_ms,
            finished_at_ms: core.finished_at_ms,
            next_offset: snapshot.next_offset,
            output_preview: snapshot.output_preview,
            preview_start_offset: snapshot.preview_start_offset,
            output_complete: core.finalized && core.eof_sources == core.expected_sources,
            capture_omitted_bytes: snapshot.capture_omitted_bytes,
            stream_dropped_bytes: core.stream_dropped_bytes,
        }
    }

    fn is_finished(&self) -> bool {
        self.core
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .terminal
            .is_some()
    }

    fn consume_result(
        &self,
        max_output_bytes: usize,
        starting_call: bool,
        input_bytes_written: Option<usize>,
    ) -> ExecSessionResult {
        let mut core = self.core.lock().unwrap_or_else(|e| e.into_inner());
        let read = core.capture.take_model_pending(max_output_bytes);
        result_from_core(
            self,
            self.guard.as_deref(),
            &mut core,
            read,
            starting_call,
            input_bytes_written,
        )
    }

    fn cancelled_without_consuming(&self) -> ExecSessionResult {
        ExecSessionResult {
            resource_oom: None,
            outcome: ToolCallOutcome::Cancelled {
                reason: ToolCancellationReason::TurnCancel,
            },
            exec_session_id: Some(self.id.clone()),
            output: String::new(),
            output_truncated: false,
            omitted_bytes: 0,
            exit_code: None,
            timed_out: false,
            cancelled: true,
            input_bytes_written: None,
            log_path: None,
        }
    }
}

fn result_from_core(
    session: &ManagedSession,
    guard: Option<&super::resource_guard::ExecResourceGuard>,
    core: &mut SessionCore,
    read: ModelRead,
    starting_call: bool,
    input_bytes_written: Option<usize>,
) -> ExecSessionResult {
    let id = &session.id;
    let raw_output = read
        .chunks
        .iter()
        .map(|chunk| chunk.text.as_str())
        .collect::<String>();

    let output = match core.model_reflower.as_mut() {
        Some(reflower) => {
            let mut joined = reflower.feed(&raw_output);
            if core.finalized {
                joined.push_str(&reflower.finish());
            }
            let stripped = crate::process::exec::truncate::strip_ansi(&joined);
            crate::process::exec::truncate::collapse_cr_overwrites(&stripped)
        }
        None => {
            let stripped = crate::process::exec::truncate::strip_ansi(&raw_output);
            crate::process::exec::truncate::collapse_cr_overwrites(&stripped)
        }
    };
    let exit_code = core.exit.as_ref().and_then(|exit| exit.code);
    let timed_out = matches!(core.terminal, Some(SessionTerminal::TimedOut { .. }));
    let cancelled = matches!(core.terminal, Some(SessionTerminal::Cancelled { .. }));
    let outcome = if core.terminal.is_none() {
        ToolCallOutcome::Yielded {
            exec_session_id: id.clone(),
        }
    } else if !starting_call {
        ToolCallOutcome::Completed
    } else {
        match core.terminal.as_ref().expect("terminal outcome checked") {
            SessionTerminal::Exited { exit_code: 0 } => ToolCallOutcome::Completed,
            SessionTerminal::Exited { exit_code } => failed_outcome(
                "exit_nonzero",
                format!(
                    "command exited with code {exit_code}{}",
                    status_suffix(*exit_code)
                ),
            ),
            SessionTerminal::TimedOut { .. } => {
                failed_outcome("timed_out", "command exceeded timeout_ms".into())
            }
            SessionTerminal::Cancelled {
                reason: StopPending::TurnCancel,
                ..
            } => ToolCallOutcome::Cancelled {
                reason: ToolCancellationReason::TurnCancel,
            },
            SessionTerminal::Cancelled { reason, .. } => {
                failed_outcome("execution_stopped", format!("command stopped: {reason:?}"))
            }
            SessionTerminal::Interrupted { reason } => ToolCallOutcome::Interrupted {
                reason: match reason {
                    InterruptedReason::DaemonRestart => ToolInterruptionReason::DaemonRestart,
                    InterruptedReason::UpgradeStateUnknown => {
                        ToolInterruptionReason::LegacyStateUnknown
                    }
                    InterruptedReason::LostExecution => ToolInterruptionReason::LostExecution,
                },
            },
        }
    };
    let mut result = ExecSessionResult {
        outcome,
        exec_session_id: Some(id.clone()),
        output,
        output_truncated: read.omitted_bytes > 0,
        omitted_bytes: read.omitted_bytes,
        exit_code,
        timed_out,
        cancelled,
        input_bytes_written,
        resource_oom: None,
        log_path: None,
    };

    if let Some(fact) = core.resource_oom.clone() {
        result.resource_oom = Some(qaqh_tool_core::tool_api::ResourceOomFact {
            scope: fact.scope,
            peak_rss_bytes: fact.peak_rss_bytes,
            recovery_hint: fact.recovery_hint,
        });
    } else if let Some(sample) =
        guard.and_then(|guard| guard.registry().on_demand_telemetry(id.as_str()))
        && sample.should_emit(matches!(result.outcome, ToolCallOutcome::Yielded { .. }))
    {
        let elapsed = (now_ms() - session.started_at_ms).max(0) as u64 / 1000;
        result.output.push('\n');
        result.output.push_str(&sample.format_line(elapsed));
    }
    result
}

fn wait_for_call(
    session: &Arc<ManagedSession>,
    guard: Option<&super::resource_guard::ExecResourceGuard>,
    window: Duration,
    max_output_bytes: usize,
    cancellation: Option<&Arc<AtomicBool>>,
    starting_call: bool,
) -> ExecSessionResult {
    let deadline = Instant::now() + window;
    let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if core.terminal.is_some() {
            let read = core.capture.take_model_pending(max_output_bytes);
            return result_from_core(session, guard, &mut core, read, starting_call, None);
        }
        if cancellation.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            drop(core);
            if starting_call {
                #[cfg(any(unix, windows))]
                request_stop_inner(session, StopPending::TurnCancel);
            } else {
                return session.cancelled_without_consuming();
            }
            core = session.core.lock().unwrap_or_else(|e| e.into_inner());
        }
        let now = Instant::now();
        if now >= deadline {
            let read = core.capture.take_model_pending(max_output_bytes);
            return result_from_core(session, guard, &mut core, read, starting_call, None);
        }
        let slice = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(100));
        let (next, _) = session
            .changed
            .wait_timeout(core, slice)
            .unwrap_or_else(|e| e.into_inner());
        core = next;
    }
}

fn spawn_reader(
    session: Arc<ManagedSession>,
    mut reader: Box<dyn Read + Send>,
    source: OutputSource,
) {
    std::thread::Builder::new()
        .name(format!("exec-read-{}", session.id.as_str()))
        .spawn(move || {

            let mut buffer = [0u8; 64 * 1024];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => append_output(&session, source, &buffer[..count]),
                    Err(error)
                        if error.kind() == std::io::ErrorKind::Interrupted
                            || error.kind() == std::io::ErrorKind::WouldBlock =>
                    {
                        std::thread::sleep(Duration::from_millis(10)); // ALLOW-POLL: 非阻塞 PTY/管道读返回 WouldBlock，无 OS 可读事件原语
                    }
                    Err(error) => {
                        log::debug!("exec session {} output read: {error}", session.id);
                        break;
                    }
                }
            }
            finish_source(&session, source);
        })
        .expect("spawn execution output collector");
}

fn append_output(session: &ManagedSession, source: OutputSource, bytes: &[u8]) {
    let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
    if core.finalized {
        return;
    }
    let chunks = core.capture.append_bytes(source, bytes);
    publish_chunks(session, &chunks, &core);
    drop(core);
    session.changed.notify_all();
}

fn finish_source(session: &ManagedSession, source: OutputSource) {
    let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
    if core.finalized {
        return;
    }
    let chunks = core.capture.finish_source(source);
    publish_chunks(session, &chunks, &core);
    core.eof_sources += 1;
    drop(core);
    session.changed.notify_all();
}

fn publish_chunks(session: &ManagedSession, chunks: &[OutputChunk], core: &SessionCore) {
    if chunks.is_empty() {
        return;
    }

    debug_assert!(
        chunks.windows(2).all(|w| w[0].source == w[1].source
            && w[0].end_offset == w[1].start_offset),
        "capture 在一批内按同源连续 offset 分配"
    );
    let watermark = core.capture.watermark();
    let source = chunks[0].source;
    let start_offset = chunks[0].start_offset;
    let end_offset = chunks[chunks.len() - 1].end_offset;
    let text = chunks
        .iter()
        .map(|chunk| chunk.text.as_str())
        .collect::<String>();
    session.publisher.output(
        &session.id,
        start_offset,
        end_offset,
        vocab_source(source),
        text,
        &watermark,
        core.stream_dropped_bytes,
    );
}

fn vocab_source(source: OutputSource) -> ExecOutputSource {
    match source {
        OutputSource::Stdout | OutputSource::Terminal => ExecOutputSource::Stdout,
        OutputSource::Stderr => ExecOutputSource::Stderr,
    }
}

#[cfg(any(unix, windows))]
fn watch_process(inner: Arc<ManagerInner>, session: Arc<ManagedSession>, timeout_ms: Option<u64>) {
    let deadline = timeout_ms.map(|ms| Instant::now() + Duration::from_millis(ms));
    let watcher = super::pid_wait::PidWatcher::open(
        session.process.lock().unwrap_or_else(|e| e.into_inner()).guard_pid(),
    );
    let mut watch_failed = false;
    let exit = loop {
        let finalized = session.is_finished();
        let result = {
            let mut process = session.process.lock().unwrap_or_else(|e| e.into_inner());
            if process.is_closed() {
                return;
            }
            let result = process.try_wait();
            if let Ok(Some(status)) = &result {
                let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
                core.exit = Some(status.clone());
            }
            result
        };
        match result {
            Ok(Some(status)) => {
                if finalized {
                    return;
                }
                break status;
            }
            Ok(None) if finalized => {
                watcher.wait(None, true);
                continue;
            }
            Ok(None) => {}
            Err(error) => {
                log::error!("exec session {} wait failed: {error}", session.id);
                watch_failed = true;
                let mut process = session.process.lock().unwrap_or_else(|e| e.into_inner());
                let _ = process.kill_group();
            }
        }

        if deadline.is_some_and(|at| Instant::now() >= at) {
            request_stop_inner(&session, StopPending::Timeout);
        }
        let (stop_reason, stop_started) = {
            let core = session.core.lock().unwrap_or_else(|e| e.into_inner());
            (core.stop_reason, core.stop_started)
        };
        if matches!(stop_reason, Some(StopPending::Interrupt | StopPending::TurnCancel))
            && stop_started.is_some_and(|at| at.elapsed() >= Duration::from_secs(2))
        {
            let _ = session.process.lock().unwrap_or_else(|e| e.into_inner()).kill_group();
        }
        watcher.wait(deadline, stop_reason.is_some());
    };

    {
        let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
        core.exit = Some(exit.clone());
    }
    session.changed.notify_all();

    {
        let mut process = session.process.lock().unwrap_or_else(|e| e.into_inner());
        process.close_terminal();
    }

    let mut eof_deadline = Instant::now() + OUTPUT_EOF_SETTLE;
    let mut escalated = false;
    loop {
        let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
        if core.eof_sources == core.expected_sources {
            break;
        }
        let now = Instant::now();
        if now >= eof_deadline {
            drop(core);
            if escalated {
                break;
            }
            let _ = session
                .process
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .kill_group();
            escalated = true;
            eof_deadline = Instant::now() + OUTPUT_EOF_SETTLE;
            continue;
        }
        let (next, _) = session
            .changed
            .wait_timeout(core, eof_deadline.saturating_duration_since(now))
            .unwrap_or_else(|e| e.into_inner());
        core = next;
        if core.eof_sources == core.expected_sources {
            break;
        }
    }
    finalize_session(inner, &session, Some(exit), watch_failed);
}

#[cfg(any(unix, windows))]
fn request_stop_inner(session: &ManagedSession, reason: StopPending) {
    let changed = {
        let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
        if core.finalized || core.exit.is_some() {
            return;
        }
        if core.stop_reason == Some(reason) {
            false
        } else if core.stop_reason.is_some()
            && reason != StopPending::Timeout
            && reason != StopPending::Shutdown
        {
            false
        } else {

            core.stop_reason = Some(reason);
            core.stop_started = Some(Instant::now());
            true
        }
    };
    if changed {
        session.publisher.upsert(session.view());
    } else {
        return;
    }
    let mut process = session.process.lock().unwrap_or_else(|e| e.into_inner());
    let result = match reason {
        StopPending::Interrupt | StopPending::TurnCancel => process.interrupt(),
        StopPending::Terminate | StopPending::Timeout | StopPending::Shutdown => {
            process.kill_group()
        }
    };
    if let Err(error) = result {
        log::debug!("exec session {} stop signal: {error}", session.id);
    }
    session.changed.notify_all();
}

#[cfg(any(unix, windows))]
fn force_shutdown_finalize(inner: Arc<ManagerInner>, session: &Arc<ManagedSession>) {
    let observed_exit = {
        let mut process = session.process.lock().unwrap_or_else(|e| e.into_inner());
        let _ = process.kill_group();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if process.is_closed() {
                break None;
            }
            match process.try_wait() {
                Ok(Some(exit)) => break Some(exit),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(PROCESS_WATCH_INTERVAL); // ALLOW-POLL: kill_group 后 1s 内 try_wait 收尸，std Child 无带超时 wait
                }
                Ok(None) => break None,
                Err(error) => {
                    log::error!("exec session {} shutdown reap failed: {error}", session.id);
                    break None;
                }
            }
        }
    };
    let deadline = Instant::now() + OUTPUT_EOF_SETTLE;
    let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
    while core.eof_sources < core.expected_sources && Instant::now() < deadline {
        let wait = deadline.saturating_duration_since(Instant::now());
        let (next, _) = session
            .changed
            .wait_timeout(core, wait)
            .unwrap_or_else(|e| e.into_inner());
        core = next;
    }
    drop(core);
    let watch_failed = observed_exit.is_none();
    finalize_session(inner, session, observed_exit, watch_failed);
}

fn spawn_pty_or_pipe(
    tty: bool,
    spec: &qaqh_tool_pty::SessionSpec,
) -> Result<
    (
        ProcessControl,
        Box<dyn Write + Send>,
        Vec<(Box<dyn Read + Send>, OutputSource)>,
        usize,
        bool,
    ),
    ExecManagerError,
> {
    if tty {
        let process = qaqh_tool_pty::spawn_pty(spec).map_err(|error| {
            manager_error(
                ExecManagerErrorKind::Spawn,
                format!("spawn PTY command: {error}"),
                0,
            )
        })?;
        #[cfg(unix)]
        let process = {
            let mut process = process;
            if let Err(error) = process.set_pty_writer_nonblocking() {
                let _ = process.kill_group();
                return Err(manager_error(
                    ExecManagerErrorKind::Spawn,
                    format!("configure PTY input: {error}"),
                    0,
                ));
            }
            process
        };
        let (io, process) = process.into_parts();
        Ok((
            ProcessControl::Pty(process),
            io.writer,
            vec![(io.reader, OutputSource::Terminal)],
            1,
            true,
        ))
    } else {
        let process = qaqh_tool_pty::spawn_pipe_split(spec).map_err(|error| {
            manager_error(
                ExecManagerErrorKind::Spawn,
                format!("spawn pipe command: {error}"),
                0,
            )
        })?;
        let (io, process) = process.into_parts();
        Ok((
            ProcessControl::Pipe(process),
            io.writer,
            vec![
                (io.stdout, OutputSource::Stdout),
                (io.stderr, OutputSource::Stderr),
            ],
            2,
            false,
        ))
    }
}

fn finalize_session(
    inner: Arc<ManagerInner>,
    session: &ManagedSession,
    exit: Option<qaqh_tool_pty::SessionExit>,
    watch_failed: bool,
) {

    let effective_exit_code = {
        let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
        if core.finalized {
            return;
        }
        core.exit = exit.clone().or(core.exit.clone());
        core.exit.as_ref().and_then(|exit| exit.code)
    };
    let oom_fact = inner.guard.registry().oom_fact(
        session.id.as_str(),
        effective_exit_code,
        &session.command,
    );
    let (view, mut transcript, truncated, release_slot) = {
        let mut core = session.core.lock().unwrap_or_else(|e| e.into_inner());
        if core.finalized {
            return;
        }
        let complete = core.eof_sources == core.expected_sources;
        for source in [
            OutputSource::Terminal,
            OutputSource::Stdout,
            OutputSource::Stderr,
        ] {
            let chunks = core.capture.finish_source(source);
            publish_chunks(session, &chunks, &core);
        }
        let exit_observed = exit.is_some() || core.exit.is_some();
        let output = match (
            core.stop_reason,
            exit.and_then(|status| status.code),
            watch_failed,
        ) {
            (Some(StopPending::Timeout), code, _) => {
                SessionTerminal::TimedOut { exit_code: code }
            }
            (Some(StopPending::Shutdown), code, _) if exit_observed => {
                SessionTerminal::Cancelled {
                    reason: StopPending::Shutdown,
                    exit_code: code,
                }
            }
            (Some(StopPending::Shutdown), _, _) => SessionTerminal::Interrupted {
                reason: InterruptedReason::LostExecution,
            },
            (Some(reason), code, _) => SessionTerminal::Cancelled {
                reason,
                exit_code: code,
            },
            (None, Some(exit_code), false) => SessionTerminal::Exited { exit_code },
            _ => SessionTerminal::Interrupted {
                reason: InterruptedReason::LostExecution,
            },
        };
        core.terminal = Some(output.clone());
        core.state = report_state(output);
        core.finished_at_ms = Some(now_ms());
        core.finalized = true;
        core.resource_oom = oom_fact;
        let snapshot = core.capture.snapshot();
        let mut transcript = snapshot
            .transcript_head
            .iter()
            .map(|chunk| chunk.text.as_str())
            .collect::<String>();
        if snapshot.capture_omitted_bytes > 0 {
            transcript.push_str(&format!(
                "\n[{} bytes omitted from captured transcript]\n",
                snapshot.capture_omitted_bytes
            ));
        }
        transcript.extend(
            snapshot
                .transcript_tail
                .iter()
                .map(|chunk| chunk.text.as_str()),
        );
        let truncated = snapshot.capture_omitted_bytes > 0 || !complete;
        let release_slot = !core.active_slot_released;
        core.active_slot_released = true;
        // Release transcript/preview buffers atomically with `finalized = true`
        // (does not touch `model_pending`, which waiters may still read).
        core.capture.release_after_finalize();
        let view = ExecSessionView {
            id: session.id.as_str().to_string(),
            owner_session_id: session.owner_session_id.clone(),
            origin_turn_id: Some(session.origin_turn_id.clone()),
            origin_call_id: Some(session.origin_call_id.clone()),
            state: core.state.clone(),
            tty: session.tty,
            command: session.command.clone(),
            cwd: session.cwd.clone(),
            started_at_ms: session.started_at_ms,
            finished_at_ms: core.finished_at_ms,
            next_offset: snapshot.next_offset,
            output_preview: snapshot.output_preview,
            preview_start_offset: snapshot.preview_start_offset,
            output_complete: complete,
            capture_omitted_bytes: snapshot.capture_omitted_bytes,
            stream_dropped_bytes: core.stream_dropped_bytes,
        };
        (view, transcript, truncated, release_slot)
    };

    session
        .publisher
        .finish(view, std::mem::take(&mut transcript), truncated);
    {
        *session
            .writer
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }
    #[cfg(any(unix, windows))]
    {
        *session
            .process
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = ProcessControl::Closed;
    }
    session.changed.notify_all();

    inner.guard.registry().release(session.id.as_str());
    if release_slot {
        release_active(&inner, &session.owner_session_id);
    }
}

impl Default for ExecSessionManager {
    fn default() -> Self {
        Self::new()
    }
}

fn write_input(session: &ManagedSession, input: &[u8]) -> Result<usize, (String, usize)> {
    #[cfg(windows)]
    {
        return write_input_windows(session, input);
    }
    #[cfg(not(windows))]
    super::input::write_nonblocking(&session.writer, input)
}


#[cfg(windows)]
struct InputWriteFlight(Arc<AtomicBool>);

#[cfg(windows)]
impl Drop for InputWriteFlight {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[cfg(windows)]
fn write_input_windows(session: &ManagedSession, input: &[u8]) -> Result<usize, (String, usize)> {
    if session
        .input_write_in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err((
            "a previous stdin write is still blocked; the execution is stopping".into(),
            0,
        ));
    }

    let writer = Arc::clone(&session.writer);
    let input = input.to_vec();
    let input_len = input.len();
    let progress = Arc::new(AtomicUsize::new(0));
    let worker_progress = Arc::clone(&progress);
    let worker_flight = Arc::clone(&session.input_write_in_flight);
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let worker = std::thread::Builder::new()
        .name(format!("exec-input-{}", session.id.as_str()))
        .spawn(move || {
            let flight = InputWriteFlight(worker_flight);
            let result = write_input_blocking(&writer, &input, &worker_progress);
            drop(flight);
            let _ = sender.send(result);
        });
    if let Err(error) = worker {
        session
            .input_write_in_flight
            .store(false, Ordering::Release);
        return Err((format!("start stdin writer: {error}"), 0));
    }

    match receiver.recv_timeout(Duration::from_secs(5)) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            let written = progress.load(Ordering::Acquire);
            if written == input_len {
                return Ok(written);
            }
            terminate_after_unsettled_input(session);
            let _ = receiver.recv_timeout(Duration::from_secs(1));
            Err((
                format!("stdin write timed out after {written} bytes; execution was terminated"),
                written,
            ))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            let written = progress.load(Ordering::Acquire);
            terminate_after_unsettled_input(session);
            Err((
                format!("stdin writer stopped after {written} bytes; execution was terminated"),
                written,
            ))
        }
    }
}

#[cfg(windows)]
fn write_input_blocking(
    writer: &Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    input: &[u8],
    progress: &AtomicUsize,
) -> Result<usize, (String, usize)> {
    let mut writer_guard = writer.lock().unwrap_or_else(|error| error.into_inner());
    let Some(writer) = writer_guard.as_mut() else {
        return Err((
            "stdin is closed; the execution has finished".to_string(),
            0,
        ));
    };
    let mut written = 0;
    while written < input.len() {
        match writer.write(&input[written..]) {
            Ok(0) => return Err(("stdin closed before all input was written".into(), written)),
            Ok(count) => {
                written += count;
                progress.store(written, Ordering::Release);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10)); // ALLOW-POLL: 非阻塞 stdin write 返回 WouldBlock，无 OS 写就绪等待原语
            }
            Err(error) => {
                return Err((
                    format!("stdin write failed after {written} bytes: {error}"),
                    written,
                ));
            }
        }
    }
    Ok(written)
}

#[cfg(windows)]
fn terminate_after_unsettled_input(session: &ManagedSession) {
    request_stop_inner(session, StopPending::Terminate);
    let force_kill = {
        let core = session
            .core
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        !core.finalized
            && core.exit.is_none()
            && matches!(
                core.stop_reason,
                Some(StopPending::Interrupt | StopPending::TurnCancel)
            )
    };
    if force_kill {
        let _ = session
            .process
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .kill_group();
    }
}

fn release_active(inner: &ManagerInner, owner_session_id: &str) {
    let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.active_total = state.active_total.saturating_sub(1);
    if let Some(count) = state.active_by_owner.get_mut(owner_session_id) {
        *count = count.saturating_sub(1);
        if *count == 0 {
            state.active_by_owner.remove(owner_session_id);
        }
    }
}

fn reap_expired(inner: &ManagerInner) {
    let cutoff = now_ms().saturating_sub(TERMINAL_RETENTION.as_millis() as i64);
    let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.sessions.retain(|_, session| {
        let core = session.core.lock().unwrap_or_else(|e| e.into_inner());
        core.terminal.is_none()
            || core
                .finished_at_ms
                .map_or(true, |finished| finished > cutoff)
    });
}


#[cfg(all(test, unix))]

#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::capture::ExecOutputWatermark;
    use super::*;

    #[derive(Debug, Default)]
    struct RecordingPublisher {
        outputs: Mutex<Vec<(u64, u64, ExecOutputSource, String)>>,
    }

    impl ExecSessionPublisher for RecordingPublisher {
        fn upsert(&self, _view: ExecSessionView) {}

        fn output(
            &self,
            _exec_session_id: &ExecSessionId,
            start_offset: u64,
            end_offset: u64,
            source: ExecOutputSource,
            text: String,
            _watermark: &ExecOutputWatermark,
            _stream_dropped_bytes: u64,
        ) {
            self.outputs
                .lock()
                .unwrap()
                .push((start_offset, end_offset, source, text));
        }

        fn finish(&self, _view: ExecSessionView, _transcript: String, _truncated: bool) {}
    }

    fn request(command: &str, yield_time_ms: u32, timeout_ms: Option<u64>) -> ExecSessionStart {
        ExecSessionStart {
            owner_session_id: "SES-EXEC-TEST".into(),
            origin_turn_id: "TURN-EXEC-TEST".into(),
            origin_call_id: "CALL-EXEC-TEST".into(),
            command: command.into(),
            cwd: None,
            argv: vec!["/bin/sh".into(), "-c".into(), command.into()],
            env: Vec::new(),
            tty: false,
            timeout_ms,
            yield_time_ms,
            max_output_bytes: 4096,
            cancellation: Arc::new(AtomicBool::new(false)),
            sandbox_spec: None,
        }
    }

    #[test]
    fn split_pipe_captures_both_streams_and_exit_status() {
        let manager = ExecSessionManager::new();
        let success_publisher = Arc::new(RecordingPublisher::default());
        let success = manager
            .start(
                request("printf diagnostic >&2; exit 0", 1000, None),
                success_publisher.clone(),
            )
            .expect("successful command");
        assert_eq!(success.outcome, ToolCallOutcome::Completed);
        assert_eq!(success.exit_code, Some(0));
        assert!(success_publisher.outputs.lock().unwrap().iter().any(
            |(_, _, source, text)| *source == ExecOutputSource::Stderr && text == "diagnostic"
        ));

        let failed_publisher = Arc::new(RecordingPublisher::default());
        let failed = manager
            .start(
                request("printf stdout; printf stderr >&2; exit 7", 1000, None),
                failed_publisher.clone(),
            )
            .expect("nonzero command");
        assert_eq!(failed.exit_code, Some(7));
        assert!(matches!(
            failed.outcome,
            ToolCallOutcome::Failed { ref error } if error.code == "exit_nonzero"
        ));

        let mut outputs = failed_publisher.outputs.lock().unwrap().clone();
        outputs.sort_by_key(|(start, _, _, _)| *start);
        assert!(outputs.iter().any(|(_, _, source, text)| {
            *source == ExecOutputSource::Stdout && text == "stdout"
        }));
        assert!(outputs.iter().any(|(_, _, source, text)| {
            *source == ExecOutputSource::Stderr && text == "stderr"
        }));
        for (start, end, _, text) in &outputs {
            assert_eq!(end - start, text.len() as u64);
        }
        for pair in outputs.windows(2) {
            assert_eq!(
                pair[0].1, pair[1].0,
                "global output offsets must be contiguous"
            );
        }
        manager.shutdown();
    }

    #[test]
    fn shutdown_session_stops_only_its_owned_processes() {
        let manager = ExecSessionManager::new();
        let a = manager
            .start(
                request("sleep 30", 20, None),
                Arc::new(RecordingPublisher::default()),
            )
            .expect("start A");
        assert!(matches!(a.outcome, ToolCallOutcome::Yielded { .. }));
        let mut b_request = request("sleep 30", 20, None);
        b_request.owner_session_id = "OTHER-SESSION".into();
        let b = manager
            .start(b_request, Arc::new(RecordingPublisher::default()))
            .expect("start B");
        assert!(matches!(b.outcome, ToolCallOutcome::Yielded { .. }));
        manager
            .shutdown_session("SES-EXEC-TEST")
            .expect("confirmed stop");
        assert!(manager.list("SES-EXEC-TEST").is_empty());
        let other = manager.list("OTHER-SESSION");
        assert_eq!(other.len(), 1);
        assert!(matches!(other[0].state, ExecSessionState::Running));
        manager.shutdown();
    }

    #[test]
    fn yielded_pipe_poll_collects_new_output_and_finishes() {
        let manager = ExecSessionManager::new();
        let publisher = Arc::new(RecordingPublisher::default());
        let initial = manager
            .start(
                request("printf first; sleep 0.2; printf second", 20, None),
                publisher,
            )
            .expect("yielding command");
        let exec_session_id = match initial.outcome {
            ToolCallOutcome::Yielded { exec_session_id } => exec_session_id,
            outcome => panic!("expected yielded outcome, got {outcome:?}"),
        };
        let polled = manager
            .poll(ExecSessionPoll {
                exec_session_id,
                owner_session_id: "SES-EXEC-TEST".into(),
                chars: String::new(),
                yield_time_ms: 1000,
                max_output_bytes: 4096,
                cancellation: Arc::new(AtomicBool::new(false)),
            })
            .expect("poll yielded command");
        assert_eq!(polled.outcome, ToolCallOutcome::Completed);
        let output = format!("{}{}", initial.output, polled.output);
        assert!(
            output.contains("first"),
            "initial output was lost: {output:?}"
        );
        assert!(
            output.contains("second"),
            "polled output was lost: {output:?}"
        );

        let background = manager
            .start(
                request("sleep 0.1", 20, None),
                Arc::new(RecordingPublisher::default()),
            )
            .expect("background command");
        assert!(matches!(
            background.outcome,
            ToolCallOutcome::Yielded { .. }
        ));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !manager
            .list("SES-EXEC-TEST")
            .iter()
            .any(|view| view.command == "sleep 0.1" && view.is_terminal())
        {
            assert!(
                Instant::now() < deadline,
                "background exit was not published"
            );
            std::thread::sleep(Duration::from_millis(20)); // ALLOW-POLL: 测试侧等待后台子进程发布终态，管理器无发布通知通道
        }
        manager.shutdown();
    }

    #[test]
    fn pty_poll_writes_input_and_returns_the_response() {
        let manager = ExecSessionManager::new();
        let mut start = request(r#"read -r value; printf 'reply:%s\n' "$value""#, 20, None);
        start.tty = true;
        let initial = manager
            .start(start, Arc::new(RecordingPublisher::default()))
            .expect("interactive command");
        let exec_session_id = match initial.outcome {
            ToolCallOutcome::Yielded { exec_session_id } => exec_session_id,
            outcome => panic!("expected yielded outcome, got {outcome:?}"),
        };
        let polled = manager
            .poll(ExecSessionPoll {
                exec_session_id,
                owner_session_id: "SES-EXEC-TEST".into(),
                chars: "hello\n".into(),
                yield_time_ms: 1000,
                max_output_bytes: 4096,
                cancellation: Arc::new(AtomicBool::new(false)),
            })
            .expect("write terminal input and poll");
        assert_eq!(polled.outcome, ToolCallOutcome::Completed);
        assert!(polled.input_bytes_written.unwrap_or_default() >= 6);
        assert!(
            polled.output.contains("reply:hello"),
            "response missing: {:?}",
            polled.output
        );
        manager.shutdown();
    }

    #[test]
    fn hard_timeout_kills_the_command_and_returns_timed_out() {
        let manager = ExecSessionManager::new();
        let result = manager
            .start(
                request("sleep 5", 1000, Some(50)),
                Arc::new(RecordingPublisher::default()),
            )
            .expect("timed out command");
        assert!(result.timed_out);
        assert!(matches!(
            result.outcome,
            ToolCallOutcome::Failed { ref error } if error.code == "timed_out"
        ));
        manager.shutdown();
    }

    #[derive(Debug)]
    struct ManagerExecHost {
        manager: Arc<ExecSessionManager>,
    }

    impl ManagerExecHost {
        fn to_core_result(result: ExecSessionResult) -> qaqh_tool_core::tool_api::ExecCommandResult {
            qaqh_tool_core::tool_api::ExecCommandResult {
                outcome: result.outcome,
                exec_session_id: result.exec_session_id,
                output: result.output,
                output_truncated: result.output_truncated,
                omitted_bytes: result.omitted_bytes,
                exit_code: result.exit_code,
                timed_out: result.timed_out,
                cancelled: result.cancelled,
                input_bytes_written: result.input_bytes_written,
                resource_oom: result.resource_oom.map(|fact| {
                    qaqh_tool_core::tool_api::ResourceOomFact {
                        scope: fact.scope,
                        peak_rss_bytes: fact.peak_rss_bytes,
                        recovery_hint: fact.recovery_hint,
                    }
                }),
                log_path: result.log_path,
            }
        }
    }

    impl qaqh_tool_core::tool_api::ExecSessionHost for ManagerExecHost {
        fn exec_command(
            &self,
            context: &qaqh_tool_core::ToolCallContext,
            request: qaqh_tool_core::tool_api::ExecCommandRequest,
        ) -> Result<qaqh_tool_core::tool_api::ExecCommandResult, qaqh_tool_core::tool_api::ToolError>
        {
            self.manager
                .start(
                    ExecSessionStart {
                        owner_session_id: context.session_id.clone(),
                        origin_turn_id: "TURN-GUARD".into(),
                        origin_call_id: "CALL-GUARD".into(),
                        command: request.command,
                        cwd: request.cwd,
                        argv: request.argv,
                        env: request.env,
                        tty: request.tty,
                        timeout_ms: request.timeout_ms,
                        yield_time_ms: request.yield_time_ms,
                        max_output_bytes: request.max_output_chars as usize * 4,
                        cancellation: Arc::new(AtomicBool::new(false)),
                        sandbox_spec: request.sandbox_spec,
                    },
                    Arc::new(RecordingPublisher::default()),
                )
                .map(Self::to_core_result)
                .map_err(|error| {
                    qaqh_tool_core::tool_api::ToolError::new(
                        qaqh_tool_core::tool_api::ToolErrorKind::Execution,
                        error.message,
                    )
                })
        }

        fn write_stdin(
            &self,
            context: &qaqh_tool_core::ToolCallContext,
            request: qaqh_tool_core::tool_api::WriteStdinRequest,
        ) -> Result<qaqh_tool_core::tool_api::ExecCommandResult, qaqh_tool_core::tool_api::ToolError>
        {
            self.manager
                .poll(ExecSessionPoll {
                    exec_session_id: request.exec_session_id,
                    owner_session_id: context.session_id.clone(),
                    chars: request.chars,
                    yield_time_ms: request.yield_time_ms,
                    max_output_bytes: request.max_output_chars as usize * 4,
                    cancellation: Arc::new(AtomicBool::new(false)),
                })
                .map(Self::to_core_result)
                .map_err(|error| {
                    qaqh_tool_core::tool_api::ToolError::new(
                        qaqh_tool_core::tool_api::ToolErrorKind::Execution,
                        error.message,
                    )
                })
        }
    }

    #[tokio::test]
    async fn exec_memory_limit_kills_only_child_and_reports_oom_failure_card() {
        use crate::process::exec_session::resource_guard::guard_test_support::ConfigGuard;
        use crate::process::exec_session::resource_guard::ResourceGuardConfig;
        use qaqh_tool_core::permission::PermissionLevel;
        use qaqh_tool_core::tool_api::{CancellationToken, SandboxMode, SandboxSpec, ToolCallSource};
        use qaqh_tool_core::v2::{ErrorDetail, ErrorStage};

        if !super::super::resource_guard::guard_test_support::systemd_user_scope_available() {
            eprintln!(
                "SKIP(gate): systemd --user 不可用——反证 3 分层 B 属实机必跑项，\
                 本环境如实登记跳过（见验收日志）"
            );
            return;
        }

        let failed_units_before = failed_qaqh_exec_units();
        let mib = 1024 * 1024;

        let _config = ConfigGuard::set(ResourceGuardConfig {
            enabled: true,
            memory_high_bytes: None,
            memory_max_bytes: Some(64 * mib),
            memory_swap_max_bytes: Some(0),
            cpu_quota_percent: None,
            oom_score_adj: 600,
        });
        let manager = Arc::new(ExecSessionManager::new());
        let context = Arc::new(qaqh_tool_core::ToolCallContext {
            call_id: "c-guard".into(),
            session_id: "SES-GUARD".into(),
            workspace_root: std::env::temp_dir(),
            permission_level: PermissionLevel::WorkspaceWrite,
            sandbox: SandboxMode::Main,
            sandbox_spec: SandboxSpec::disabled(),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(60),
            cancellation: CancellationToken::new(),
            exec_progress: None,
            exec_host: Some(Arc::new(ManagerExecHost {
                manager: manager.clone(),
            })),
            official_web: None,
            source: ToolCallSource::Model,
        });

        let failure = qaqh_tool_core::v2::ErasedAsyncTool::erase(crate::process::exec_session::ExecCommandTool)
            .run(
                context.clone(),
                &serde_json::json!({
                    "cmd": "X=$(dd if=/dev/zero bs=1048576 count=192 2>/dev/null | tr '\\0' 'x'); sleep 30",
                }),
            )
            .expect("args decode ok")
            .await
            .expect_err("OOM kill must surface as a v2 resource failure card");
        assert_eq!(failure.stage, ErrorStage::Resource);
        assert_eq!(failure.code.as_str(), "resource_oom_killed");
        assert!(failure.retryable, "OOM 击杀必须标记可重试");
        assert!(
            matches!(&failure.detail, ErrorDetail::ResourceOom { scope, peak_rss_bytes }
                if scope.starts_with("qaqh-exec-")
                    && peak_rss_bytes.is_some_and(|peak| peak >= 63 * mib)),
            "归因必须指向本会话 scope 且峰值达限，实测 {:?}",
            failure.detail
        );
        assert!(
            failure
                .recovery_hint
                .as_deref()
                .is_some_and(|hint| hint.contains("OOM-killed")),
            "失败卡必须携带降级建议，实测 {:?}",
            failure.recovery_hint
        );

        let survivor = qaqh_tool_core::v2::ErasedAsyncTool::erase(crate::process::exec_session::ExecCommandTool)
            .run(
                context,
                &serde_json::json!({ "cmd": "printf alive" }),
            )
            .expect("args decode ok")
            .await
            .expect("host and manager must survive the OOM kill");
        assert!(
            matches!(&survivor, qaqh_tool_core::v2::ToolArtifact::ExecOutput { output: qaqh_tool_core::v2::ContentRef2::Inline { text }, .. }
                if text.contains("alive")),
            "幸存命令输出异常: {survivor:?}"
        );

        let residue = failed_qaqh_exec_units();
        let stale: Vec<&String> = residue
            .iter()
            .filter(|unit| !failed_units_before.contains(unit))
            .collect();
        assert!(
            stale.is_empty(),
            "release() 后不得残留 qaqh-exec-* 失败 unit: {stale:?}"
        );
        manager.shutdown();
    }

    fn failed_qaqh_exec_units() -> Vec<String> {
        let Ok(output) = std::process::Command::new("systemctl")
            .arg("--user")
            .arg("list-units")
            .arg("--failed")
            .arg("--no-legend")
            .output()
        else {
            return Vec::new();
        };
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .filter(|unit| unit.starts_with("qaqh-exec-"))
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn exec_poll_appends_on_demand_resource_telemetry_without_polling_thread() {
        use super::super::resource_guard::resource_guard_tests::task_thread_names;
        let manager = ExecSessionManager::new();
        let before = task_thread_names();
        let initial = manager
            .start(
                request("sleep 3", 250, None),
                Arc::new(RecordingPublisher::default()),
            )
            .expect("start long-run command");
        let exec_session_id = match initial.outcome {
            ToolCallOutcome::Yielded { exec_session_id } => exec_session_id,
            outcome => panic!("expected yielded outcome, got {outcome:?}"),
        };
        let after_start = task_thread_names();
        let polled = manager
            .poll(ExecSessionPoll {
                exec_session_id,
                owner_session_id: "SES-EXEC-TEST".into(),
                chars: String::new(),
                yield_time_ms: 1000,
                max_output_bytes: 4096,
                cancellation: Arc::new(AtomicBool::new(false)),
            })
            .expect("poll long-run command");
        assert!(matches!(polled.outcome, ToolCallOutcome::Yielded { .. }));
        let combined = format!("{}{}", initial.output, polled.output);
        let telemetry = regex::Regex::new(
            r"\[resource\] tree_rss=\d+\.\d{2}GiB \(peak=\d+\.\d{2}GiB, host_avail=\d+\.\d{2}GiB\) elapsed=\d+s",
        )
        .unwrap();
        assert!(
            telemetry.is_match(&combined),
            "遥测行缺失或格式漂移: {combined:?}"
        );
        let after_poll = task_thread_names();

        let persistent = |names: &std::collections::HashSet<String>| {
            names
                .iter()
                .filter(|name| {
                    !name.starts_with("exec-watch-") && !name.starts_with("exec-read-")
                })
                .cloned()
                .collect::<std::collections::HashSet<_>>()
        };
        let before = persistent(&before);
        let after_start = persistent(&after_start);
        let after_poll = persistent(&after_poll);
        assert_eq!(
            before, after_start,
            "start 引入了非 exec-watch-*/exec-read-* 线程: {:?}",
            after_start.difference(&before).collect::<Vec<_>>()
        );
        assert_eq!(
            before, after_poll,
            "poll 引入了非 exec-watch-*/exec-read-* 线程（后台轮询实现必红）: {:?}",
            after_poll.difference(&before).collect::<Vec<_>>()
        );
        manager.shutdown();
    }

    fn ptmx_fd_count() -> usize {
        std::fs::read_dir("/proc/self/fd")
            .expect("读取 /proc/self/fd")
            .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
            .filter(|target| target == std::path::Path::new("/dev/ptmx"))
            .count()
    }

    #[test]
    fn exec_finalize_immediately_releases_pty_fds_and_capture_memory() {
        let manager = ExecSessionManager::new();
        let baseline = ptmx_fd_count();
        for index in 0..20 {
            let mut tty_request = request("printf tty-done", 5000, None);
            tty_request.tty = true;
            let started = manager
                .start(tty_request, Arc::new(RecordingPublisher::default()))
                .unwrap_or_else(|error| panic!("tty run {index} failed to start: {error:?}"));
            assert_eq!(
                started.outcome,
                ToolCallOutcome::Completed,
                "tty run {index} did not reach its terminal state"
            );
            assert_eq!(started.exit_code, Some(0), "tty run {index} exit code");
        }
        assert_eq!(
            ptmx_fd_count(),
            baseline,
            "terminal exec sessions leaked /dev/ptmx FDs"
        );
        {
            let state = manager.inner.state.lock().unwrap();
            assert_eq!(state.sessions.len(), 20, "finalized sessions must linger");
            for session in state.sessions.values() {
                let core = session.core.lock().unwrap();
                assert!(core.finalized, "session {} not finalized", session.id.as_str());
                assert_eq!(
                    core.capture.resident_bytes(),
                    0,
                    "session {} kept Capture buffers after finalize",
                    session.id.as_str()
                );
                assert!(
                    session.writer.lock().unwrap().is_none(),
                    "session {} kept its stdin writer after finalize",
                    session.id.as_str()
                );
            }
        }
        manager.shutdown();
    }
}
