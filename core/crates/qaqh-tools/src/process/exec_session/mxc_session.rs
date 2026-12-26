//! MXC piped execution session adapter for `exec_session` (ADR-0080 §6).
//!
//! The session is a `MxcChild` with separate stdin/stdout/stderr pipes: there
//! is no PTY, no terminal resize and no console signal channel. `interrupt`
//! (Ctrl-C / `\u{3}` / turn cancel) is therefore a real kill request, never a
//! pretend Ctrl-C byte. MXC owns the process job; no drain acknowledgement is
//! invented when termination is requested. The per-session scratch directory
//! is removed on drop after bounded termination.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use qaqh_config_schema::policy::SandboxSpec;
use qaqh_sandbox::mxc::{MxcChild, MxcError, MxcExit, MxcRunRequest};

use crate::process::exec::mxc_support::{
    MxcEnvLayers, MxcScratch, build_environment, collect_redactions, resolve_cwd, sandbox_argv,
};

const DROP_KILL_WAIT_BUDGET: Duration = Duration::from_secs(2);
const DROP_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Pipes taken from a live MXC child plus the session handle that owns it.
pub(crate) struct MxcSpawnedPipes {
    pub(crate) session: MxcSession,
    pub(crate) stdin: Box<dyn Write + Send>,
    pub(crate) stdout: Box<dyn Read + Send>,
    pub(crate) stderr: Box<dyn Read + Send>,
}

/// Owned handle of one piped MXC session. `Drop` performs bounded termination
/// and removes the scratch directory.
pub(crate) struct MxcSession {
    child: MxcChild,
    scratch: Option<MxcScratch>,
    terminal: bool,
    tool_call_id: String,
}

impl MxcSession {
    #[allow(dead_code)]
    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn scratch_path(&self) -> Option<&std::path::Path> {
        self.scratch.as_ref().map(MxcScratch::path)
    }

    pub(crate) fn try_wait(&mut self) -> std::io::Result<Option<qaqh_tool_pty::SessionExit>> {
        match self.child.try_wait() {
            Ok(Some(exit)) => {
                self.terminal = true;
                Ok(Some(session_exit(exit)))
            }
            Ok(None) => Ok(None),
            Err(error) => Err(std::io::Error::other(error.summary())),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn wait(&mut self) -> std::io::Result<qaqh_tool_pty::SessionExit> {
        match self.child.wait() {
            Ok(exit) => {
                self.terminal = true;
                Ok(session_exit(exit))
            }
            Err(error) => Err(std::io::Error::other(error.summary())),
        }
    }

    /// No console/PTY exists inside the MXC sandbox: interrupt requests kill
    /// the child (and its job tree where the backend supports it).
    pub(crate) fn interrupt(&mut self) -> std::io::Result<()> {
        self.kill_group()
    }

    pub(crate) fn kill_group(&mut self) -> std::io::Result<()> {
        match self.child.kill() {
            Ok(()) => Ok(()),
            Err(error) => Err(std::io::Error::other(error.summary())),
        }
    }
}

impl Drop for MxcSession {
    fn drop(&mut self) {
        if !self.terminal {
            if let Err(error) = self.child.kill() {
                log::warn!(
                    "[exec:mxc] session drop kill failed ({}): {}",
                    self.tool_call_id,
                    error.summary()
                );
            }
            let deadline = Instant::now() + DROP_KILL_WAIT_BUDGET;
            loop {
                match self.child.try_wait() {
                    Ok(Some(_)) => {
                        self.terminal = true;
                        break;
                    }
                    Ok(None) if Instant::now() < deadline => {
                        // ALLOW-POLL: bounded drop reap of an MXC child after a kill request.
                        std::thread::sleep(DROP_POLL_INTERVAL);
                    }
                    Ok(None) => {
                        log::warn!(
                            "[exec:mxc] session drop: termination not confirmed within {:?} ({}); descendants may remain",
                            DROP_KILL_WAIT_BUDGET,
                            self.tool_call_id
                        );
                        break;
                    }
                    Err(error) => {
                        log::warn!(
                            "[exec:mxc] session drop wait failed ({}): {}",
                            self.tool_call_id,
                            error.summary()
                        );
                        break;
                    }
                }
            }
        }
        if let Some(scratch) = self.scratch.take() {
            scratch.cleanup(&self.tool_call_id);
        }
    }
}

fn session_exit(exit: MxcExit) -> qaqh_tool_pty::SessionExit {
    match exit {
        MxcExit::Exited { code } => qaqh_tool_pty::SessionExit { code: Some(code) },
        MxcExit::TimedOut => {
            log::warn!(
                "[exec:mxc] MXC reported TimedOut for a session without an MXC timeout; treating exit as unconfirmed"
            );
            qaqh_tool_pty::SessionExit { code: None }
        }
    }
}

fn require_pipe<T>(pipe: Option<T>, name: &str) -> Result<T, MxcError> {
    pipe.ok_or_else(|| {
        MxcError::internal(
            "take_stdio",
            format!("MXC session did not expose its {name} pipe"),
        )
    })
}

/// Spawn the piped MXC session for an enabled Windows sandbox spec. The
/// manager owns the wall-clock timeout (no MXC timeout is set here) and drives
/// cancellation through `interrupt`/`kill_group`. Any missing stdio handle or
/// spawn failure terminates the child, removes the scratch directory and
/// returns a structured error.
pub(crate) fn spawn_piped_session(
    argv: &[String],
    env: &[(String, String)],
    cwd: Option<&str>,
    spec: &SandboxSpec,
    tool_call_id: &str,
) -> Result<MxcSpawnedPipes, MxcError> {
    if !spec.enabled {
        return Err(MxcError::invalid_request(
            "MXC session requires an enabled sandbox spec",
        ));
    }
    if argv.is_empty() {
        return Err(MxcError::invalid_request("sandbox argv must not be empty"));
    }
    let scratch = MxcScratch::create("session")?;
    let scratch_path = scratch.path().to_path_buf();

    let prepared = (|| -> Result<MxcRunRequest, MxcError> {
        // `env` arrives as the already flattened tools environment
        // (minimal + overlay + forced); it becomes the filtered minimal layer
        // over `windows_default`, and the toolchain resolver honours overrides
        // carried by it.
        let lookup = |name: &str| {
            env.iter()
                .rev()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
                .filter(|value| !value.trim().is_empty())
                .or_else(|| {
                    std::env::var(name)
                        .ok()
                        .filter(|value| !value.trim().is_empty())
                })
        };
        let toolchain = crate::process::exec::mxc_toolchain::resolve(lookup);
        let argv = sandbox_argv(argv, &toolchain)?;
        let redactions = collect_redactions(None, env);
        let empty: Vec<(String, String)> = Vec::new();
        let environment = build_environment(
            &scratch_path,
            &MxcEnvLayers {
                minimal: env,
                overlay: &empty,
                caller: &empty,
                forced: &empty,
            },
            &toolchain,
        )?;
        let cwd_path = resolve_cwd(cwd, spec, &scratch_path)?;
        Ok(MxcRunRequest::new(spec.clone(), argv, cwd_path, environment)
            .with_scratch(scratch_path.clone())
            .with_readonly(toolchain.readonly_paths().iter().cloned())
            .with_redactions(redactions))
    })();

    let request = match prepared {
        Ok(request) => request,
        Err(error) => {
            scratch.cleanup(tool_call_id);
            return Err(error);
        }
    };
    let mut child = match qaqh_sandbox::mxc::spawn(request) {
        Ok(child) => child,
        Err(error) => {
            scratch.cleanup(tool_call_id);
            return Err(error);
        }
    };

    let pipes = (|| -> Result<_, MxcError> {
        Ok((
            require_pipe(child.take_stdin(), "stdin")?,
            require_pipe(child.take_stdout(), "stdout")?,
            require_pipe(child.take_stderr(), "stderr")?,
        ))
    })();
    let (stdin, stdout, stderr) = match pipes {
        Ok(pipes) => pipes,
        Err(error) => {
            let _ = child.kill();
            let deadline = Instant::now() + DROP_KILL_WAIT_BUDGET;
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        // ALLOW-POLL: bounded cleanup of a half-initialised MXC session.
                        std::thread::sleep(DROP_POLL_INTERVAL);
                    }
                    _ => break,
                }
            }
            drop(child);
            scratch.cleanup(tool_call_id);
            return Err(error);
        }
    };

    Ok(MxcSpawnedPipes {
        session: MxcSession {
            child,
            scratch: Some(scratch),
            terminal: false,
            tool_call_id: tool_call_id.to_owned(),
        },
        stdin,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_pipe_handle_is_a_structured_internal_error() {
        let error = require_pipe::<u8>(None, "stdout").expect_err("missing pipe must fail");
        assert_eq!(
            error.code(),
            qaqh_sandbox::mxc::MxcErrorCode::Internal,
            "unexpected code: {error}"
        );
        assert!(
            error.summary().contains("stdout"),
            "error should name the missing pipe: {error}"
        );
    }
}
