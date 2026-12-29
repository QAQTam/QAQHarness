//! Thin synchronous RPC client and OS-sandboxed process handle for `fs-worker`.

use std::io::{self, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use super::protocol::{FsError, FsErrorKind, FsRequest, FsResponse};
use super::{FS_WORKER_PROTOCOL_VERSION, FS_WORKER_SUBCOMMAND, read_frame, write_frame};
#[cfg(not(windows))]
use crate::prepare_pty_launch;
use crate::{SandboxBackend, SandboxSpec, helper_exe_path};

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

enum WorkerChild {
    Std(Child),
    #[cfg(windows)]
    Mxc {
        child: crate::mxc::MxcChild,
        scratch: PathBuf,
    },
}

/// Long-lived OS-sandboxed `fs-worker` child process bound to a single
/// [`SandboxSpec`] snapshot (ADR-0088). On policy change, drop this worker and
/// spawn a new one — privileges are never widened in place.
pub struct SandboxedFsWorker {
    backend: SandboxBackend,
    payload_path: Option<PathBuf>,
    // Declared before `child` so stdio pipes close (signaling EOF) before
    // `Drop` terminates/reaps the child process.
    client: FsWorkerClient<BufReader<Box<dyn Read + Send>>, Box<dyn Write + Send>>,
    child: WorkerChild,
}

impl SandboxedFsWorker {
    pub fn spawn(
        spec: &SandboxSpec,
        cwd: Option<&str>,
        readonly_roots: &[PathBuf],
    ) -> Result<Self, String> {
        let readonly_roots = readonly_outside_writable(spec, readonly_roots)?;
        let helper = helper_exe_path().ok_or_else(|| {
            "sandbox helper executable not configured (call set_helper_path first)".to_owned()
        })?;
        let target_argv = vec![
            helper.to_string_lossy().into_owned(),
            FS_WORKER_SUBCOMMAND.to_owned(),
        ];

        let (backend, payload_path, child, stdout, stdin): (
            SandboxBackend,
            Option<PathBuf>,
            WorkerChild,
            Box<dyn Read + Send>,
            Box<dyn Write + Send>,
        ) = if spec.enabled {
            #[cfg(windows)]
            {
                let (mxc_child, scratch, stdout, stdin) =
                    spawn_windows_mxc(&helper, &target_argv, spec, cwd, &readonly_roots)?;
                (
                    SandboxBackend::WindowsProcessContainer,
                    None,
                    WorkerChild::Mxc {
                        child: mxc_child,
                        scratch,
                    },
                    stdout,
                    stdin,
                )
            }
            #[cfg(not(windows))]
            {
                let env = [("PATH".to_owned(), "/usr/bin:/bin".to_owned())];
                let mut launch = prepare_pty_launch(&target_argv, cwd, &env, spec)?;
                inject_bwrap_readonly(&mut launch, &readonly_roots)?;
                let mut cmd = Command::new(&launch.argv[0]);
                cmd.args(&launch.argv[1..]);
                if let Some(wrapper_env) = launch.wrapper_env {
                    cmd.env_clear();
                    cmd.envs(wrapper_env);
                }
                let (std_child, stdout, stdin) =
                    spawn_std_child(cmd, launch.payload_path.as_ref())?;
                (
                    launch.backend,
                    launch.payload_path,
                    WorkerChild::Std(std_child),
                    stdout,
                    stdin,
                )
            }
        } else {
            let mut cmd = Command::new(&target_argv[0]);
            cmd.args(&target_argv[1..]);
            #[cfg(not(windows))]
            {
                cmd.env_clear();
                cmd.envs([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);
            }
            let (std_child, stdout, stdin) = spawn_std_child(cmd, None)?;
            (
                SandboxBackend::None,
                None,
                WorkerChild::Std(std_child),
                stdout,
                stdin,
            )
        };

        let mut worker = Self {
            backend,
            payload_path,
            client: FsWorkerClient::new(BufReader::new(stdout), stdin),
            child,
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
            Ok(other) => Err(format!(
                "unexpected fs-worker handshake response: {other:?}"
            )),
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

fn readonly_outside_writable(
    spec: &SandboxSpec,
    roots: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for root in roots {
        let meta = std::fs::symlink_metadata(root)
            .map_err(|error| format!("inspect exec log mount {}: {error}", root.display()))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!(
                "exec log mount {} is not a real directory",
                root.display()
            ));
        }
        let covered = spec
            .writable_roots
            .iter()
            .any(|writable| path_key_within(root, writable));
        if !covered {
            out.push(root.clone());
        }
    }
    Ok(out)
}

fn path_key_within(path: &std::path::Path, dir: &std::path::Path) -> bool {
    let path = path_key(path);
    let dir = path_key(dir);
    if dir.is_empty() {
        return false;
    }
    if path == dir {
        return true;
    }
    let sep = if cfg!(windows) { '\\' } else { '/' };
    path.starts_with(&dir) && path[dir.len()..].starts_with(sep)
}

fn path_key(path: &std::path::Path) -> String {
    let mut text = path
        .to_string_lossy()
        .trim_end_matches(['/', '\\'])
        .to_owned();
    if cfg!(windows) {
        text = text.replace('/', "\\").to_ascii_lowercase();
    }
    text
}

#[cfg(not(windows))]
fn inject_bwrap_readonly(
    launch: &mut crate::PtySandboxLaunch,
    roots: &[PathBuf],
) -> Result<(), String> {
    if roots.is_empty() || launch.backend != SandboxBackend::LinuxBubblewrap {
        return Ok(());
    }
    let sep = launch
        .argv
        .iter()
        .position(|arg| arg == "--")
        .ok_or_else(|| {
            "bwrap fs-worker argv has no -- separator; refusing to drop the exec-log mount"
                .to_owned()
        })?;
    let mut binds = Vec::with_capacity(roots.len() * 3);
    for root in roots {
        let text = root
            .to_str()
            .ok_or_else(|| format!("exec log mount {} is not utf-8", root.display()))?
            .to_owned();
        binds.push("--ro-bind".to_owned());
        binds.push(text.clone());
        binds.push(text);
    }
    for (offset, arg) in binds.into_iter().enumerate() {
        launch.argv.insert(sep + offset, arg);
    }
    Ok(())
}

fn spawn_std_child(
    mut command: Command,
    payload_path: Option<&PathBuf>,
) -> Result<(Child, Box<dyn Read + Send>, Box<dyn Write + Send>), String> {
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
    Ok((child, Box::new(stdout), Box::new(stdin)))
}

#[cfg(windows)]
fn spawn_windows_mxc(
    helper: &std::path::Path,
    target_argv: &[String],
    spec: &SandboxSpec,
    cwd: Option<&str>,
    readonly_roots: &[PathBuf],
) -> Result<
    (
        crate::mxc::MxcChild,
        PathBuf,
        Box<dyn Read + Send>,
        Box<dyn Write + Send>,
    ),
    String,
> {
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::mxc::{MxcRunRequest, SandboxEnvironment};
    use crate::path_policy::VerifiedAbsPath;

    static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(1);

    let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
    let scratch = std::env::temp_dir().join(format!("qaqh-fs-worker-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&scratch)
        .map_err(|err| format!("create fs-worker scratch dir: {err}"))?;

    let launch_result = (|| -> Result<crate::mxc::MxcChild, String> {
        let env = SandboxEnvironment::windows_default(&scratch)
            .map_err(|err| format!("build fs-worker sandbox env: {err}"))?;

        let resolved_cwd = resolve_windows_cwd(cwd, spec, &scratch);
        let mut rw_verified: Vec<VerifiedAbsPath> = Vec::new();
        for root in spec.writable_roots.iter().chain(std::iter::once(&scratch)) {
            if let Ok(v) = VerifiedAbsPath::from_path_native(root) {
                rw_verified.push(v);
            }
        }

        let mut readonly_paths: Vec<PathBuf> = Vec::new();
        // In read-only tier (`writable_roots` empty), grant `workspace_root`
        // read-only so `read`/`glob`/`grep` remain usable inside MXC while
        // writes stay blocked by the OS container.
        if spec.writable_roots.is_empty()
            && let Some(ws) = spec.workspace_root.as_ref()
            && let Ok(ws_verified) = VerifiedAbsPath::from_path_native(ws)
            && std::fs::symlink_metadata(ws_verified.as_path())
                .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
            && !rw_verified
                .iter()
                .any(|rw| ws_verified.is_within(rw) || rw.is_within(&ws_verified))
        {
            readonly_paths.push(ws_verified.as_path().to_path_buf());
        }

        let helper_verified = VerifiedAbsPath::from_path_native(helper)
            .map_err(|err| format!("invalid fs-worker helper path: {err}"))?;
        let helper_covered = rw_verified
            .iter()
            .any(|rw| helper_verified.is_within(rw) || rw.is_within(&helper_verified))
            || readonly_paths.iter().any(|ro| {
                VerifiedAbsPath::from_path_native(ro).is_ok_and(|ro_v| {
                    helper_verified.is_within(&ro_v) || ro_v.is_within(&helper_verified)
                })
            });
        if !helper_covered {
            readonly_paths.push(helper_verified.as_path().to_path_buf());
        }
        readonly_paths.extend(readonly_roots.iter().cloned());

        let req = MxcRunRequest::new(spec.clone(), target_argv.to_vec(), resolved_cwd, env)
            .with_scratch(scratch.clone())
            .with_readonly(readonly_paths);

        crate::mxc::spawn(req).map_err(|err| format!("spawn sandboxed fs-worker via MXC: {err}"))
    })();

    let mut child = match launch_result {
        Ok(child) => child,
        Err(err) => {
            cleanup_windows_scratch(&scratch);
            return Err(err);
        }
    };
    let stdin = match child.take_stdin() {
        Some(stdin) => stdin,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            cleanup_windows_scratch(&scratch);
            return Err("fs-worker MXC stdin pipe missing".to_owned());
        }
    };
    let stdout = match child.take_stdout() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            cleanup_windows_scratch(&scratch);
            return Err("fs-worker MXC stdout pipe missing".to_owned());
        }
    };
    Ok((child, scratch, stdout, stdin))
}

#[cfg(windows)]
fn resolve_windows_cwd(
    requested: Option<&str>,
    spec: &SandboxSpec,
    scratch: &std::path::Path,
) -> PathBuf {
    let is_usable_dir = |p: &std::path::Path| {
        std::fs::symlink_metadata(p)
            .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
    };
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(raw);
        if is_usable_dir(&candidate) {
            return candidate;
        }
    }
    if let Some(ws) = spec.workspace_root.as_ref()
        && is_usable_dir(ws)
    {
        return ws.clone();
    }
    for root in &spec.writable_roots {
        if is_usable_dir(root) {
            return root.clone();
        }
    }
    scratch.to_path_buf()
}

#[cfg(windows)]
fn cleanup_windows_scratch(scratch: &std::path::Path) {
    for attempt in 0..6 {
        if std::fs::remove_dir_all(scratch).is_ok() || !scratch.exists() {
            return;
        }
        if attempt < 5 {
            // ALLOW-POLL: bounded handle-close retry for Windows fs-worker scratch cleanup
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
    }
}

impl Drop for SandboxedFsWorker {
    fn drop(&mut self) {
        match &mut self.child {
            WorkerChild::Std(child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
            #[cfg(windows)]
            WorkerChild::Mxc { child, scratch } => {
                let _ = child.kill();
                let _ = child.wait();
                cleanup_windows_scratch(scratch);
            }
        }
        if let Some(path) = self.payload_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}
