//! Sandbox-routed file I/O facade for built-in file tools (ADR-0088).
//!
//! When `ctx.sandbox_spec.enabled` and a sandbox helper executable is registered
//! (on Linux/macOS with `local-exec`), all operations execute inside a
//! session-scoped `SandboxedFsWorker` child process bound to the exact
//! `ctx.sandbox_spec`. Sandbox denials (`EACCES`/`EPERM`/`EROFS`) are returned
//! directly as `io::ErrorKind::PermissionDenied` and NEVER fall back to host I/O.

use std::io;
use std::path::Path;

use crate::file_shared::atomic_write;
use crate::tool_api::ToolCallContext;

#[cfg(all(
    feature = "local-exec",
    any(target_os = "linux", target_os = "macos", windows)
))]
mod routed {
    use std::collections::HashMap;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};

    use qaqh_sandbox::SandboxSpec;
    use qaqh_sandbox::fs_worker::{FsError, FsRequest, FsResponse, SandboxedFsWorker};

    struct Entry {
        spec: SandboxSpec,
        readonly_roots: Vec<PathBuf>,
        worker: SandboxedFsWorker,
    }

    static POOL: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();

    fn pool() -> &'static Mutex<HashMap<String, Entry>> {
        POOL.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn fs_err_to_io(err: FsError) -> io::Error {
        let kind = if err.kind.is_sandbox_denial() {
            io::ErrorKind::PermissionDenied
        } else {
            match err.kind {
                qaqh_sandbox::fs_worker::FsErrorKind::NotFound => io::ErrorKind::NotFound,
                qaqh_sandbox::fs_worker::FsErrorKind::AlreadyExists => io::ErrorKind::AlreadyExists,
                qaqh_sandbox::fs_worker::FsErrorKind::IsADirectory => io::ErrorKind::IsADirectory,
                qaqh_sandbox::fs_worker::FsErrorKind::NotADirectory => io::ErrorKind::NotADirectory,
                qaqh_sandbox::fs_worker::FsErrorKind::InvalidInput => io::ErrorKind::InvalidInput,
                qaqh_sandbox::fs_worker::FsErrorKind::LimitExceeded => io::ErrorKind::InvalidData,
                _ => io::ErrorKind::Other,
            }
        };
        io::Error::new(kind, err.message)
    }

    fn request_paths(request: &FsRequest) -> Vec<&Path> {
        match request {
            FsRequest::Ping => Vec::new(),
            FsRequest::Stat { path, .. }
            | FsRequest::Read { path, .. }
            | FsRequest::ListDir { path }
            | FsRequest::WriteAtomic { path, .. }
            | FsRequest::CreateDirAll { path }
            | FsRequest::RemoveFile { path }
            | FsRequest::RemoveDirAll { path } => vec![path],
            FsRequest::Rename { from, to } => vec![from, to],
            FsRequest::Walk { root, .. } | FsRequest::Grep { root, .. } => vec![root],
        }
    }

    fn targets_exec_log(session_id: &str, request: &FsRequest) -> bool {
        if !qaqh_config_schema::exec_log_path::session_id_is_one_component(session_id) {
            return false;
        }
        let data_dir = qaqh_config_schema::platform::data_dir();
        let exec_dir =
            qaqh_config_schema::exec_log_path::exec_output_log_dir(&data_dir, session_id);
        request_paths(request).into_iter().any(|path| {
            let normalized = qaqh_tool_core::path_util::normalize_lexically(path);
            qaqh_config_schema::exec_log_path::is_direct_exec_log_target(&exec_dir, &normalized)
        })
    }

    fn reject_exec_log_symlinks(session_id: &str, request: &FsRequest) -> io::Result<()> {
        if !targets_exec_log(session_id, request) {
            return Ok(());
        }
        let data_dir = qaqh_config_schema::platform::data_dir();
        let exec_dir =
            qaqh_config_schema::exec_log_path::exec_output_log_dir(&data_dir, session_id);
        for path in request_paths(request) {
            let normalized = qaqh_tool_core::path_util::normalize_lexically(path);
            if !qaqh_config_schema::exec_log_path::is_direct_exec_log_target(&exec_dir, &normalized)
            {
                continue;
            }
            match std::fs::symlink_metadata(&normalized) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "exec log path is a symlink",
                    ));
                }
                Ok(meta) if meta.is_dir() => {
                    for entry in std::fs::read_dir(&normalized)? {
                        let entry = entry?;
                        if entry.file_type()?.is_symlink() {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                "exec log directory contains a symlink",
                            ));
                        }
                    }
                }
                Ok(_) | Err(_) => {}
            }
        }
        Ok(())
    }

    fn exec_log_mounts(session_id: &str, request: &FsRequest) -> io::Result<Vec<PathBuf>> {
        let data_dir = qaqh_config_schema::platform::data_dir();
        if targets_exec_log(session_id, request) {
            qaqh_config_schema::exec_log_path::prepare_exec_log_dir(&data_dir, session_id)?;
            reject_exec_log_symlinks(session_id, request)?;
        }
        Ok(
            qaqh_config_schema::exec_log_path::existing_exec_log_dir(&data_dir, session_id)
                .into_iter()
                .collect(),
        )
    }

    pub fn call(
        session_id: &str,
        spec: &SandboxSpec,
        workspace_root: &Path,
        request: &FsRequest,
    ) -> io::Result<FsResponse> {
        let readonly_roots = exec_log_mounts(session_id, request)?;
        let mut guard = pool()
            .lock()
            .map_err(|_| io::Error::other("fs-worker pool lock poisoned"))?;
        let needs_respawn = match guard.get(session_id) {
            Some(entry) => entry.spec != *spec || entry.readonly_roots != readonly_roots,
            None => true,
        };
        if needs_respawn {
            // Drop any previous worker before spawning the new one so old
            // sandbox handles are immediately torn down on spec change.
            guard.remove(session_id);
            let cwd = workspace_root.to_str();
            let worker = SandboxedFsWorker::spawn(spec, cwd, &readonly_roots)
                .map_err(|msg| io::Error::new(io::ErrorKind::PermissionDenied, msg))?;
            guard.insert(
                session_id.to_owned(),
                Entry {
                    spec: spec.clone(),
                    readonly_roots,
                    worker,
                },
            );
        }
        let entry = guard
            .get_mut(session_id)
            .ok_or_else(|| io::Error::other("fs-worker entry missing after spawn"))?;
        match entry.worker.call(request) {
            Ok(FsResponse::Error(err)) => Err(fs_err_to_io(err)),
            Ok(resp) => Ok(resp),
            Err(io_err) => {
                // Evict broken worker; never silently fall back to host I/O.
                guard.remove(session_id);
                Err(io_err)
            }
        }
    }

    pub fn evict_session(session_id: &str) {
        if let Some(pool) = POOL.get()
            && let Ok(mut guard) = pool.lock()
        {
            guard.remove(session_id);
        }
    }

    pub fn should_route(spec: &SandboxSpec) -> bool {
        spec.enabled && qaqh_sandbox::helper_exe_path().is_some()
    }

    pub fn absolute_path(workspace_root: &Path, path: &str) -> PathBuf {
        let p = Path::new(path);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            workspace_root.join(p)
        };
        qaqh_tool_core::path_util::normalize_lexically(&joined)
    }
}

pub(crate) fn atomic_write_in(ctx: &ToolCallContext, path: &str, content: &str) -> io::Result<()> {
    #[cfg(all(
        feature = "local-exec",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::WriteAtomic {
            path: routed::absolute_path(&ctx.workspace_root, path),
            bytes: content.as_bytes().to_vec(),
            create_parents: true,
        };
        return routed::call(
            &ctx.session_id,
            &ctx.sandbox_spec,
            &ctx.workspace_root,
            &req,
        )
        .map(|_| ());
    }
    if let Some(parent) = Path::new(path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let _ = ctx;
    atomic_write(path, content)
}

pub(crate) fn read_to_string_in(ctx: &ToolCallContext, path: &str) -> io::Result<String> {
    #[cfg(all(
        feature = "local-exec",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::Read {
            path: routed::absolute_path(&ctx.workspace_root, path),
            max_bytes: None,
        };
        return match routed::call(
            &ctx.session_id,
            &ctx.sandbox_spec,
            &ctx.workspace_root,
            &req,
        )? {
            qaqh_sandbox::fs_worker::FsResponse::Bytes { data, .. } => String::from_utf8(data)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err)),
            other => Err(io::Error::other(format!(
                "unexpected fs-worker response for Read: {other:?}"
            ))),
        };
    }
    let _ = ctx;
    std::fs::read_to_string(path)
}

#[allow(dead_code)]
pub(crate) fn rename_in(ctx: &ToolCallContext, from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(all(
        feature = "local-exec",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::Rename {
            from: routed::absolute_path(&ctx.workspace_root, &from.to_string_lossy()),
            to: routed::absolute_path(&ctx.workspace_root, &to.to_string_lossy()),
        };
        return routed::call(
            &ctx.session_id,
            &ctx.sandbox_spec,
            &ctx.workspace_root,
            &req,
        )
        .map(|_| ());
    }
    let _ = ctx;
    std::fs::rename(from, to)
}

pub(crate) fn is_routed(ctx: &ToolCallContext) -> bool {
    #[cfg(all(
        feature = "local-exec",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    {
        return routed::should_route(&ctx.sandbox_spec);
    }
    #[cfg(not(all(
        feature = "local-exec",
        any(target_os = "linux", target_os = "macos", windows)
    )))]
    {
        let _ = ctx;
        false
    }
}

/// Immediately drop any cached sandboxed `fs-worker` for `session_id` (used
/// after a single-call widened write so elevated handles never linger).
pub fn evict_session(session_id: &str) {
    #[cfg(all(
        feature = "local-exec",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    routed::evict_session(session_id);
    #[cfg(not(all(
        feature = "local-exec",
        any(target_os = "linux", target_os = "macos", windows)
    )))]
    let _ = session_id;
}

pub(crate) fn walk_files_in(
    ctx: &ToolCallContext,
    root: &Path,
    max_entries: Option<usize>,
) -> io::Result<(Vec<std::path::PathBuf>, bool)> {
    #[cfg(all(
        feature = "local-exec",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::Walk {
            root: routed::absolute_path(&ctx.workspace_root, &root.to_string_lossy()),
            max_depth: None,
            max_entries,
        };
        return match routed::call(
            &ctx.session_id,
            &ctx.sandbox_spec,
            &ctx.workspace_root,
            &req,
        )? {
            qaqh_sandbox::fs_worker::FsResponse::WalkEntries { entries, truncated } => {
                let files = entries
                    .into_iter()
                    .filter(|e| !e.is_dir)
                    .map(|e| e.path)
                    .collect();
                Ok((files, truncated))
            }
            other => Err(io::Error::other(format!(
                "unexpected fs-worker response for Walk: {other:?}"
            ))),
        };
    }
    let _ = (ctx, root, max_entries);
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "walk_files_in is only used when sandbox_fs routing is active",
    ))
}

pub(crate) fn read_bytes_in(
    ctx: &ToolCallContext,
    path: &Path,
    max_bytes: u64,
) -> io::Result<Vec<u8>> {
    #[cfg(all(
        feature = "local-exec",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::Read {
            path: routed::absolute_path(&ctx.workspace_root, &path.to_string_lossy()),
            max_bytes: Some(max_bytes),
        };
        return match routed::call(
            &ctx.session_id,
            &ctx.sandbox_spec,
            &ctx.workspace_root,
            &req,
        )? {
            qaqh_sandbox::fs_worker::FsResponse::Bytes { data, .. } => Ok(data),
            other => Err(io::Error::other(format!(
                "unexpected fs-worker response for Read: {other:?}"
            ))),
        };
    }
    let _ = (ctx, path, max_bytes);
    std::fs::read(path)
}

#[allow(dead_code)]
pub(crate) fn remove_file_in(ctx: &ToolCallContext, path: &str) -> io::Result<()> {
    #[cfg(all(
        feature = "local-exec",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::RemoveFile {
            path: routed::absolute_path(&ctx.workspace_root, path),
        };
        return routed::call(
            &ctx.session_id,
            &ctx.sandbox_spec,
            &ctx.workspace_root,
            &req,
        )
        .map(|_| ());
    }
    let _ = ctx;
    let _ = Path::new(path);
    std::fs::remove_file(path)
}
