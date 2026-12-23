//! MXC execution API: one-shot blocking run and interactive piped child.
//!
//! No SDK type appears in any public signature. Every real backend,
//! wait or kill error becomes a sanitized [`MxcError`] and revokes the
//! in-process enforcement proof; nothing here ever retries outside the sandbox.

use std::io::{Read, Write};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::error::{MxcError, MxcErrorCode, classify_warnings};
use super::request::MxcRunRequest;
use super::policy::{self, BackendExit, BackendProcess, BackendStreamCloser};

const POLL_INTERVAL: Duration = Duration::from_millis(10);
const DRAIN_GRACE: Duration = Duration::from_millis(750);
const CLOSER_WAIT: Duration = Duration::from_secs(2);

/// Terminal result of waiting on an interactive child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MxcExit {
    /// Root process exited with this code. Descendant drain is not implied.
    Exited { code: i32 },
    /// MXC's request timeout elapsed and termination was requested.
    TimedOut,
}

/// Outcome of a one-shot run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MxcRunOutcome {
    Exited { code: i32 },
    /// Deadline elapsed; termination was requested. Tree drain is unconfirmed.
    TimedOut,
    /// Cancel flag observed; termination was requested. Tree drain is unconfirmed.
    Cancelled,
}

/// Captured result of [`run_blocking`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MxcRunOutput {
    pub outcome: MxcRunOutcome,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Non-security MXC warnings (redacted). Empty when the backend emitted none.
    pub warnings: Vec<String>,
    /// True for timed-out/cancelled runs: termination was requested but MXC
    /// provides no structured confirmation that every descendant drained.
    pub termination_unconfirmed: bool,
}

/// Interactive sandboxed child backed by separate stdin/stdout/stderr pipes
/// (no PTY, per ADR-0080).
pub struct MxcChild {
    process: BackendProcess,
    terminal: Option<MxcExit>,
    warnings: Vec<String>,
    failed: Option<MxcError>,
}

impl MxcChild {
    pub fn id(&self) -> u32 {
        self.process.id()
    }

    pub fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
        self.process.take_stdin()
    }

    pub fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.process.take_stdout()
    }

    pub fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.process.take_stderr()
    }

    /// Non-blocking terminal check. On first terminal observation warnings are
    /// snapshotted; a security warning becomes an error and revokes the proof.
    pub fn try_wait(&mut self) -> Result<Option<MxcExit>, MxcError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        if let Some(exit) = self.terminal {
            return Ok(Some(exit));
        }
        match self.process.try_wait()? {
            None => Ok(None),
            Some(exit) => {
                let exit = map_exit(exit);
                self.observe_terminal(exit)?;
                Ok(Some(exit))
            }
        }
    }

    /// Request termination of the child (and its process tree where supported).
    pub fn kill(&mut self) -> Result<(), MxcError> {
        self.process.kill()
    }

    /// Block until the root exits or MXC's timeout elapses.
    pub fn wait(&mut self) -> Result<MxcExit, MxcError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        if let Some(exit) = self.terminal {
            return Ok(exit);
        }
        let exit = map_exit(self.process.wait()?);
        self.observe_terminal(exit)?;
        Ok(exit)
    }

    /// Snapshot of non-security warnings after a terminal wait (redacted).
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    fn observe_terminal(&mut self, exit: MxcExit) -> Result<(), MxcError> {
        self.terminal = Some(exit);
        let warnings = self.process.warnings();
        let (security, operational) = classify_warnings(&warnings);
        if !security.is_empty() {
            crate::enforcement::invalidate_runtime_proof();
            let error = MxcError::security_warning(&security);
            self.failed = Some(error.clone());
            return Err(error);
        }
        self.warnings = operational;
        Ok(())
    }
}

/// Spawn an interactive piped child. Never falls back to a bare process.
pub fn spawn(request: MxcRunRequest) -> Result<MxcChild, MxcError> {
    let prepared = policy::prepare(request)?;
    let process = prepared.spawn()?;
    Ok(MxcChild {
        process,
        terminal: None,
        warnings: Vec::new(),
        failed: None,
    })
}

/// Run one command to completion inside MXC, capturing stdout/stderr bytes.
///
/// The deadline is enforced both by MXC (`process.timeout`) and by this polling
/// loop; observing the cancel flag requests termination via `kill`. A timeout
/// or cancellation reports `termination_unconfirmed = true`: MXC offers no
/// structured drain acknowledgement.
pub fn run_blocking(request: MxcRunRequest) -> Result<MxcRunOutput, MxcError> {
    let prepared = policy::prepare(request)?;
    let timeout = prepared.timeout;
    let cancel = prepared.cancel.clone();
    let mut process = prepared.spawn()?;

    // One-shot runs have no stdin producer: close the child's stdin immediately.
    drop(process.take_stdin());
    let stdout_closer = process.stdout_closer();
    let stderr_closer = process.stderr_closer();
    let stdout_pump = spawn_pump("qaqh-mxc-stdout", process.take_stdout())?;
    let stderr_pump = match spawn_pump("qaqh-mxc-stderr", process.take_stderr()) {
        Ok(pump) => pump,
        Err(error) => {
            let _ = process.kill();
            let _ = process.wait();
            return Err(error);
        }
    };

    let started = Instant::now();
    let deadline = timeout.map(|limit| started + limit);
    let mut forced: Option<MxcRunOutcome> = None;
    let mut natural: Option<MxcRunOutcome> = None;
    loop {
        if let Some(flag) = &cancel
            && flag.load(Ordering::Acquire)
        {
            forced = Some(MxcRunOutcome::Cancelled);
            break;
        }
        match process.try_wait()? {
            Some(BackendExit::Exited(code)) => {
                natural = Some(MxcRunOutcome::Exited { code });
                break;
            }
            Some(BackendExit::TimedOut) => {
                natural = Some(MxcRunOutcome::TimedOut);
                break;
            }
            None => {}
        }
        if let Some(limit) = deadline
            && Instant::now() >= limit
        {
            forced = Some(MxcRunOutcome::TimedOut);
            break;
        }
        // ALLOW-POLL: sync MXC child wait loop with cancel/deadline
        std::thread::sleep(POLL_INTERVAL);
    }

    let outcome = if let Some(forced_outcome) = forced {
        if let Err(error) = process.kill() {
            // Termination failed: never claim the process tree is gone and do
            // not block joining readers that may never observe EOF.
            close_closers(stdout_closer, stderr_closer);
            drop(process);
            return Err(error);
        }
        if let Err(error) = process.wait() {
            close_closers(stdout_closer, stderr_closer);
            drop(process);
            return Err(error);
        }
        forced_outcome
    } else {
        match natural {
            Some(outcome) => outcome,
            None => {
                close_closers(stdout_closer, stderr_closer);
                drop(process);
                return Err(MxcError::internal(
                    "wait_loop",
                    "sandbox wait loop ended without an outcome",
                ));
            }
        }
    };

    let warnings = process.warnings();
    drop(process);
    let (stdout, stderr, stdout_error, stderr_error) = collect_pumps(
        &stdout_pump,
        &stderr_pump,
        stdout_closer,
        stderr_closer,
    );

    let (security, operational) = classify_warnings(&warnings);
    if !security.is_empty() {
        crate::enforcement::invalidate_runtime_proof();
        return Err(MxcError::security_warning(&security));
    }
    if matches!(outcome, MxcRunOutcome::Exited { .. }) {
        if let Some(error) = stdout_error {
            return Err(MxcError::structured(
                MxcErrorCode::BackendError,
                format!("reading sandbox stdout failed: {error}"),
                Some("ReadStdout".into()),
                None,
                None,
            ));
        }
        if let Some(error) = stderr_error {
            return Err(MxcError::structured(
                MxcErrorCode::BackendError,
                format!("reading sandbox stderr failed: {error}"),
                Some("ReadStderr".into()),
                None,
                None,
            ));
        }
    }
    let termination_unconfirmed = matches!(
        outcome,
        MxcRunOutcome::TimedOut | MxcRunOutcome::Cancelled
    );
    Ok(MxcRunOutput {
        outcome,
        stdout,
        stderr,
        warnings: operational,
        termination_unconfirmed,
    })
}

fn map_exit(exit: BackendExit) -> MxcExit {
    match exit {
        BackendExit::Exited(code) => MxcExit::Exited { code },
        BackendExit::TimedOut => MxcExit::TimedOut,
    }
}

struct Pump {
    buffer: Arc<Mutex<Vec<u8>>>,
    error: Arc<Mutex<Option<String>>>,
    done: Receiver<()>,
}

fn spawn_pump(name: &str, stream: Option<Box<dyn Read + Send>>) -> Result<Pump, MxcError> {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let error = Arc::new(Mutex::new(None));
    let buffer_thread = Arc::clone(&buffer);
    let error_thread = Arc::clone(&error);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            if let Some(mut reader) = stream {
                let mut chunk = [0u8; 8192];
                loop {
                    match reader.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(count) => {
                            let mut guard = buffer_thread
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            guard.extend_from_slice(&chunk[..count]);
                        }
                        Err(read_error) => {
                            let mut guard = error_thread
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            *guard = Some(read_error.to_string());
                            break;
                        }
                    }
                }
            }
            let _ = sender.send(());
        })
        .map_err(|error| {
            MxcError::internal(
                "spawn_reader_thread",
                format!("spawning {name} reader thread failed: {error}"),
            )
        })?;
    Ok(Pump {
        buffer,
        error,
        done: receiver,
    })
}

fn wait_pump(pump: &Pump, deadline: Instant) -> bool {
    loop {
        match pump.done.try_recv() {
            Ok(()) | Err(TryRecvError::Disconnected) => return true,
            Err(TryRecvError::Empty) => {
                if Instant::now() >= deadline {
                    return false;
                }
                // ALLOW-POLL: bounded drain wait for MXC pipe reader threads
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

fn close_closers(
    stdout: Option<BackendStreamCloser>,
    stderr: Option<BackendStreamCloser>,
) {
    if let Some(closer) = stdout {
        closer.close();
    }
    if let Some(closer) = stderr {
        closer.close();
    }
}

fn snapshot(pump: &Pump) -> (Vec<u8>, Option<String>) {
    let bytes = pump
        .buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let error = pump
        .error
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    (bytes, error)
}

fn collect_pumps(
    stdout: &Pump,
    stderr: &Pump,
    stdout_closer: Option<BackendStreamCloser>,
    stderr_closer: Option<BackendStreamCloser>,
) -> (Vec<u8>, Vec<u8>, Option<String>, Option<String>) {
    let grace_deadline = Instant::now() + DRAIN_GRACE;
    let mut stdout_done = wait_pump(stdout, grace_deadline);
    let mut stderr_done = wait_pump(stderr, grace_deadline);
    if !(stdout_done && stderr_done) {
        // A lingering descendant may still hold a pipe write end after the
        // root exited. Interrupt the parked reads instead of hanging forever.
        close_closers(stdout_closer, stderr_closer);
        let closer_deadline = Instant::now() + CLOSER_WAIT;
        if !stdout_done {
            stdout_done = wait_pump(stdout, closer_deadline);
        }
        if !stderr_done {
            stderr_done = wait_pump(stderr, closer_deadline);
        }
    }
    let _ = (stdout_done, stderr_done);
    let (stdout_bytes, stdout_error) = snapshot(stdout);
    let (stderr_bytes, stderr_error) = snapshot(stderr);
    (stdout_bytes, stderr_bytes, stdout_error, stderr_error)
}
