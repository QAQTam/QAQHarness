//! Thin synchronous RPC client and OS-sandboxed process handle for `fs-worker`.

use std::io::{self, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use super::protocol::{FsError, FsErrorKind, FsRequest, FsResponse};
use super::{FS_WORKER_PROTOCOL_VERSION, FS_WORKER_SUBCOMMAND, read_frame, write_frame};
use crate::{SandboxBackend, SandboxSpec, helper_exe_path, prepare_pty_launch};

pub struct FsWorkerClient<R, W> {
    reader: R,
    writer: W,
}

impl<R: Read, W: Write> FsWorkerClient<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Self { reader, writer }
    }

    pub fn call(&mut self, request: &FsRequest) -> io::Result<FsResponse> {
        write_frame(&mut self.writer, request)?;
        read_frame(&mut self.reader)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "fs-worker closed connection before sending response",
            )
        })
    }
}

/// Long-lived OS-sandboxed `fs-worker` child process bound to a single
/// [`SandboxSpec`] snapshot (ADR-0088). On policy change, drop this worker and
/// spawn a new one — privileges are never widened in place.
pub struct SandboxedFsWorker {
    backend: SandboxBackend,
    payload_path: Option<std::path::PathBuf>,
    child: Child,
    client: FsWorkerClient<BufReader<ChildStdout>, ChildStdin>,
}

impl SandboxedFsWorker {
    pub fn spawn(spec: &SandboxSpec, cwd: Option<&str>) -> Result<Self, String> {
        let helper = helper_exe_path().ok_or_else(|| {
            "sandbox helper executable not configured (call set_helper_path first)".to_owned()
        })?;
        let target_argv = vec![
            helper.to_string_lossy().into_owned(),
            FS_WORKER_SUBCOMMAND.to_owned(),
        ];
        let env = [("PATH".to_owned(), "/usr/bin:/bin".to_owned())];
        let (backend, payload_path, mut command) = if spec.enabled {
            let launch = prepare_pty_launch(&target_argv, cwd, &env, spec)?;
            let mut cmd = Command::new(&launch.argv[0]);
            cmd.args(&launch.argv[1..]);
            if let Some(wrapper_env) = launch.wrapper_env {
                cmd.env_clear();
                cmd.envs(wrapper_env);
            }
            (launch.backend, launch.payload_path, cmd)
        } else {
            let mut cmd = Command::new(&target_argv[0]);
            cmd.args(&target_argv[1..]);
            cmd.env_clear();
            cmd.envs(env);
            (SandboxBackend::None, None, cmd)
        };
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => {
                if let Some(path) = payload_path {
                    let _ = std::fs::remove_file(path);
                }
                return Err(format!("spawn sandboxed fs-worker: {err}"));
            }
        };
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "fs-worker stdin pipe missing".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "fs-worker stdout pipe missing".to_owned())?;
        let mut worker = Self {
            backend,
            payload_path,
            child,
            client: FsWorkerClient::new(BufReader::new(stdout), stdin),
        };
        match worker.call(&FsRequest::Ping) {
            Ok(FsResponse::Pong { protocol_version })
                if protocol_version == FS_WORKER_PROTOCOL_VERSION =>
            {
                Ok(worker)
            }
            Ok(FsResponse::Pong { protocol_version }) => Err(format!(
                "fs-worker protocol mismatch: expected {FS_WORKER_PROTOCOL_VERSION}, got {protocol_version}"
            )),
            Ok(other) => Err(format!("unexpected fs-worker handshake response: {other:?}")),
            Err(err) => Err(format!("fs-worker handshake failed: {err}")),
        }
    }

    pub fn backend(&self) -> SandboxBackend {
        self.backend
    }

    pub fn call(&mut self, request: &FsRequest) -> io::Result<FsResponse> {
        self.client.call(request)
    }

    pub fn call_ok(&mut self, request: &FsRequest) -> Result<FsResponse, FsError> {
        let resp = self
            .call(request)
            .map_err(|err| FsError::new(FsErrorKind::from_io(err.kind()), err.to_string()))?;
        if let FsResponse::Error(err) = resp {
            Err(err)
        } else {
            Ok(resp)
        }
    }
}

impl Drop for SandboxedFsWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(path) = self.payload_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}
