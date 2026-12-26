//! Sandbox-routed file I/O facade for built-in file tools (ADR-0088).
//!
//! When `ctx.sandbox_spec.enabled` and a sandbox helper executable is registered
//! (on Linux/macOS with `local-exec`), all operations execute inside a
//! session-scoped `SandboxedFsWorker` child process bound to the exact
//! `ctx.sandbox_spec`. Sandbox denials (`EACCES`/`EPERM`/`EROFS`) are returned
//! directly as `io::ErrorKind::PermissionDenied` and NEVER fall back to host I/O.

use std::io;
use std::path::Path;

use crate::file::file_shared::atomic_write;
use crate::file::tool_api::ToolCallContext;

#[cfg(all(feature = "local-exec", any(target_os = "linux", target_os = "macos", windows)))]
mod routed {
    use std::collections::HashMap;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};

    use qaqh_sandbox::SandboxSpec;
    use qaqh_sandbox::fs_worker::{FsError, FsRequest, FsResponse, SandboxedFsWorker};

    struct Entry {
        spec: SandboxSpec,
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

    pub fn call(
        session_id: &str,
        spec: &SandboxSpec,
        workspace_root: &Path,
        request: &FsRequest,
    ) -> io::Result<FsResponse> {
        let mut guard = pool()
            .lock()
            .map_err(|_| io::Error::other("fs-worker pool lock poisoned"))?;
        let needs_respawn = match guard.get(session_id) {
            Some(entry) => entry.spec != *spec,
            None => true,
        };
        if needs_respawn {
            // Drop any previous worker before spawning the new one so old
            // sandbox handles are immediately torn down on spec change.
            guard.remove(session_id);
            let cwd = workspace_root.to_str();
            let worker = SandboxedFsWorker::spawn(spec, cwd)
                .map_err(|msg| io::Error::new(io::ErrorKind::PermissionDenied, msg))?;
            guard.insert(
                session_id.to_owned(),
                Entry {
                    spec: spec.clone(),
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
        crate::file::permission::normalize_lexically(&joined)
    }
}

pub(crate) fn atomic_write_in(
    ctx: &ToolCallContext,
    path: &str,
    content: &str,
) -> io::Result<()> {
    #[cfg(all(feature = "local-exec", any(target_os = "linux", target_os = "macos", windows)))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::WriteAtomic {
            path: routed::absolute_path(&ctx.workspace_root, path),
            bytes: content.as_bytes().to_vec(),
            create_parents: true,
        };
        return routed::call(&ctx.session_id, &ctx.sandbox_spec, &ctx.workspace_root, &req)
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
    #[cfg(all(feature = "local-exec", any(target_os = "linux", target_os = "macos", windows)))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::Read {
            path: routed::absolute_path(&ctx.workspace_root, path),
            max_bytes: None,
        };
        return match routed::call(&ctx.session_id, &ctx.sandbox_spec, &ctx.workspace_root, &req)? {
            qaqh_sandbox::fs_worker::FsResponse::Bytes { data, .. } => {
                String::from_utf8(data).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
            }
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
    #[cfg(all(feature = "local-exec", any(target_os = "linux", target_os = "macos", windows)))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::Rename {
            from: routed::absolute_path(&ctx.workspace_root, &from.to_string_lossy()),
            to: routed::absolute_path(&ctx.workspace_root, &to.to_string_lossy()),
        };
        return routed::call(&ctx.session_id, &ctx.sandbox_spec, &ctx.workspace_root, &req)
            .map(|_| ());
    }
    let _ = ctx;
    std::fs::rename(from, to)
}

pub(crate) fn is_routed(ctx: &ToolCallContext) -> bool {
    #[cfg(all(feature = "local-exec", any(target_os = "linux", target_os = "macos", windows)))]
    {
        return routed::should_route(&ctx.sandbox_spec);
    }
    #[cfg(not(all(feature = "local-exec", any(target_os = "linux", target_os = "macos", windows))))]
    {
        let _ = ctx;
        false
    }
}

/// Immediately drop any cached sandboxed `fs-worker` for `session_id` (used
/// after a single-call widened write so elevated handles never linger).
pub fn evict_session(session_id: &str) {
    #[cfg(all(feature = "local-exec", any(target_os = "linux", target_os = "macos", windows)))]
    routed::evict_session(session_id);
    #[cfg(all(feature = "local-exec", windows))]
    crate::process::exec_session::iso_pty_session::evict_session(session_id);
    #[cfg(not(all(feature = "local-exec", any(target_os = "linux", target_os = "macos", windows))))]
    let _ = session_id;
}

pub(crate) fn walk_files_in(
    ctx: &ToolCallContext,
    root: &Path,
    max_entries: Option<usize>,
) -> io::Result<(Vec<std::path::PathBuf>, bool)> {
    #[cfg(all(feature = "local-exec", any(target_os = "linux", target_os = "macos", windows)))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::Walk {
            root: routed::absolute_path(&ctx.workspace_root, &root.to_string_lossy()),
            max_depth: None,
            max_entries,
        };
        return match routed::call(&ctx.session_id, &ctx.sandbox_spec, &ctx.workspace_root, &req)? {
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
    #[cfg(all(feature = "local-exec", any(target_os = "linux", target_os = "macos", windows)))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::Read {
            path: routed::absolute_path(&ctx.workspace_root, &path.to_string_lossy()),
            max_bytes: Some(max_bytes),
        };
        return match routed::call(&ctx.session_id, &ctx.sandbox_spec, &ctx.workspace_root, &req)? {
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
    #[cfg(all(feature = "local-exec", any(target_os = "linux", target_os = "macos", windows)))]
    if routed::should_route(&ctx.sandbox_spec) {
        let req = qaqh_sandbox::fs_worker::FsRequest::RemoveFile {
            path: routed::absolute_path(&ctx.workspace_root, path),
        };
        return routed::call(&ctx.session_id, &ctx.sandbox_spec, &ctx.workspace_root, &req)
            .map(|_| ());
    }
    let _ = ctx;
    let _ = Path::new(path);
    std::fs::remove_file(path)
}
