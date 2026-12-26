//! Pure QAQH-side planning for one MXC ProcessContainer execution: path
//! validation, protected-path projection (B4), placeholder creation, safe-shape
//! refusal and explicit environment/timeout checks. This module never names an
//! SDK type; `mxc::policy` turns a [`PreparedPlan`] into the SDK request.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use qaqh_config_schema::policy::NetworkPolicy;

use crate::path_policy::VerifiedAbsPath;
use crate::protected_paths::{CredentialBases, ProtectedKind, TOP_LEVEL_PROTECTED};

use super::command_line::join_argv;
use super::error::MxcError;
use super::request::{MxcRunRequest, resolve_backend};

/// Validated, MXC-independent execution plan.
#[derive(Debug, Clone)]
pub(crate) struct PreparedPlan {
    pub(crate) command_line: String,
    pub(crate) cwd: VerifiedAbsPath,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) readwrite: Vec<VerifiedAbsPath>,
    pub(crate) readonly: Vec<VerifiedAbsPath>,
    pub(crate) denied: Vec<VerifiedAbsPath>,
    pub(crate) network: NetworkPolicy,
    pub(crate) timeout: Option<Duration>,
    pub(crate) timeout_ms: Option<u32>,
    pub(crate) cancel: Option<Arc<AtomicBool>>,
    pub(crate) redactions: Vec<String>,
}

fn parse_path(path: &Path, role: &str) -> Result<VerifiedAbsPath, MxcError> {
    VerifiedAbsPath::from_path_native(path)
        .map_err(|error| MxcError::path_rejected(format!("{role}: {error}")))
}

fn push_unique(list: &mut Vec<VerifiedAbsPath>, path: VerifiedAbsPath) {
    if !list.contains(&path) {
        list.push(path);
    }
}

fn ensure_real_dir(path: &VerifiedAbsPath, role: &str) -> Result<(), MxcError> {
    match std::fs::symlink_metadata(path.as_path()) {
        Ok(meta) if meta.file_type().is_symlink() => Err(MxcError::policy_shape(format!(
            "{role} must not be a symlink or reparse point"
        ))),
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(MxcError::policy_validation(format!(
            "{role} is not a directory"
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(
            MxcError::policy_validation(format!("{role} does not exist")),
        ),
        Err(error) => Err(MxcError::policy_validation(format!(
            "inspecting {role} failed: {error}"
        ))),
    }
}

fn timeout_to_ms(timeout: Option<Duration>) -> Result<Option<u32>, MxcError> {
    match timeout {
        None => Ok(None),
        Some(duration) if duration.is_zero() => Err(MxcError::invalid_request(
            "sandbox timeout must be greater than zero",
        )),
        Some(duration) => {
            let millis = duration.as_millis().max(1);
            let value = u32::try_from(millis).map_err(|_| {
                MxcError::invalid_request("sandbox timeout exceeds u32::MAX milliseconds")
            })?;
            Ok(Some(value))
        }
    }
}

pub(crate) fn build_plan(request: MxcRunRequest) -> Result<PreparedPlan, MxcError> {
    let MxcRunRequest {
        spec,
        argv,
        cwd,
        env,
        extra_writable,
        readonly_paths,
        timeout,
        cancel,
        redactions,
    } = request;
    if !spec.enabled {
        return Err(MxcError::invalid_request(
            "sandbox spec is disabled; refusing to run outside the MXC sandbox",
        ));
    }
    resolve_backend(&spec)?;
    if spec.redirect {
        return Err(MxcError::policy_validation(
            "redirect/write-rollback mode is not supported by the MXC ProcessContainer backend",
        ));
    }
    let command_line = join_argv(&argv)?;
    let timeout_ms = timeout_to_ms(timeout)?;

    // ---- read-write roots (validation only; no filesystem mutation yet) ----
    let mut rw_dirs: Vec<VerifiedAbsPath> = Vec::new();
    for path in &spec.writable_roots {
        let verified = parse_path(path, "writable root")?;
        if verified.is_root() {
            return Err(MxcError::policy_shape(
                "a volume root cannot be a writable root",
            ));
        }
        ensure_real_dir(&verified, "writable root")?;
        push_unique(&mut rw_dirs, verified);
    }
    for path in &extra_writable {
        let verified = parse_path(path, "scratch root")?;
        if verified.is_root() {
            return Err(MxcError::policy_shape(
                "a volume root cannot be a scratch root",
            ));
        }
        // The caller (or SandboxEnvironment::windows_default) creates the
        // per-session scratch directory; the planner never creates arbitrary
        // directories outside its managed protected placeholders.
        ensure_real_dir(&verified, "scratch root")?;
        push_unique(&mut rw_dirs, verified);
    }
    if rw_dirs.is_empty() {
        return Err(MxcError::policy_validation(
            "at least one writable root is required",
        ));
    }
    for (index, left) in rw_dirs.iter().enumerate() {
        for right in &rw_dirs[index + 1..] {
            if left.is_within(right) || right.is_within(left) {
                return Err(MxcError::policy_shape(
                    "writable roots must be disjoint; ancestor/descendant writable roots create an unsafe nested protection shape",
                ));
            }
        }
    }

    let mut rw_files: Vec<VerifiedAbsPath> = Vec::new();
    for path in &spec.writable_files {
        let verified = parse_path(path, "writable file")?;
        if verified.is_root() {
            return Err(MxcError::policy_shape(
                "a volume root cannot be a writable file",
            ));
        }
        match std::fs::symlink_metadata(verified.as_path()) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(MxcError::policy_shape(
                    "writable file must not be a symlink or reparse point",
                ));
            }
            Ok(meta) if meta.is_file() => {}
            Ok(_) => {
                return Err(MxcError::policy_validation(
                    "writable_files entry is not a regular file",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(MxcError::policy_validation(
                    "writable_files entry does not exist",
                ));
            }
            Err(error) => {
                return Err(MxcError::policy_validation(format!(
                    "inspecting writable_files entry failed: {error}"
                )));
            }
        }
        push_unique(&mut rw_files, verified);
    }

    let mut explicit_ro: Vec<VerifiedAbsPath> = Vec::new();
    for path in &readonly_paths {
        let verified = parse_path(path, "read-only root")?;
        if verified.is_root() {
            return Err(MxcError::policy_shape(
                "a volume root cannot be granted read-only",
            ));
        }
        match std::fs::symlink_metadata(verified.as_path()) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(MxcError::policy_shape(
                    "read-only path must not be a symlink or reparse point",
                ));
            }
            Ok(meta) if meta.is_dir() || meta.is_file() => {}
            Ok(_) => {
                return Err(MxcError::policy_validation(
                    "read-only path has an unsupported file type",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(MxcError::policy_validation(
                    "read-only path does not exist (#1965: missing read-only grants are not trusted)",
                ));
            }
            Err(error) => {
                return Err(MxcError::policy_validation(format!(
                    "inspecting read-only path failed: {error}"
                )));
            }
        }
        push_unique(&mut explicit_ro, verified);
    }

    // ---- credential candidates: shape checks before any placeholder --------
    let bases = CredentialBases::from_process_environment()
        .map_err(|error| MxcError::environment_invalid(error.to_string()))?;
    let credential_candidates = bases
        .credential_paths()
        .map_err(|error| MxcError::path_rejected(error.to_string()))?;
    for candidate in &credential_candidates {
        if let Some(root) = rw_dirs.iter().find(|root| candidate.is_within(root))
            && !candidate.is_direct_child_of(root)
        {
            return Err(MxcError::policy_shape(
                "a credential directory is nested below a writable root; only direct-child protection is supported by MXC v1.3.0",
            ));
        }
        for grant in rw_dirs.iter().chain(rw_files.iter()).chain(explicit_ro.iter()) {
            if grant.is_within(candidate) {
                return Err(MxcError::policy_shape(
                    "an authorization lies inside a protected credential path",
                ));
            }
        }
        for grant in &explicit_ro {
            if candidate.is_within(grant) {
                return Err(MxcError::policy_shape(
                    "a read-only grant overlaps a protected credential path",
                ));
            }
        }
    }

    // ---- protected top-level entries: stat only, placeholders deferred ------
    let mut protected_ro: Vec<VerifiedAbsPath> = Vec::new();
    let mut manifest_denied: Vec<VerifiedAbsPath> = Vec::new();
    let mut protected_targets: Vec<VerifiedAbsPath> = Vec::new();
    let mut missing_placeholders: Vec<VerifiedAbsPath> = Vec::new();
    for root in &rw_dirs {
        for entry in TOP_LEVEL_PROTECTED {
            let target = root
                .join_component(entry.name)
                .map_err(|error| MxcError::path_rejected(format!("protected entry rejected: {error}")))?;
            match std::fs::symlink_metadata(target.as_path()) {
                Ok(existing) if existing.file_type().is_symlink() => {
                    return Err(MxcError::policy_shape(format!(
                        "protected target {} is a symlink or reparse point; refusing unsafe shape",
                        entry.name
                    )));
                }
                Ok(existing) => {
                    if matches!(entry.kind, ProtectedKind::ReadOnlyDir)
                        && !(existing.is_dir() || existing.is_file())
                    {
                        return Err(MxcError::policy_shape(format!(
                            "protected target {} has an unsupported file type",
                            entry.name
                        )));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if !matches!(entry.kind, ProtectedKind::DenyFile) {
                        missing_placeholders.push(target.clone());
                    }
                }
                Err(error) => {
                    return Err(MxcError::policy_validation(format!(
                        "inspecting protected entry {} failed: {error}",
                        entry.name
                    )));
                }
            }
            match entry.kind {
                ProtectedKind::ReadOnlyDir => push_unique(&mut protected_ro, target.clone()),
                ProtectedKind::DenyDir | ProtectedKind::DenyFile => {
                    push_unique(&mut manifest_denied, target.clone());
                }
            }
            push_unique(&mut protected_targets, target);
        }
    }

    // Explicit read-only toolchain grants must never overlap writable roots,
    // writable files or protected targets.
    for grant in &explicit_ro {
        for root in &rw_dirs {
            if grant.is_within(root) {
                return Err(MxcError::policy_shape(
                    "a read-only grant lies inside a writable root (nested read-only is bypassable through ancestor renames in MXC v1.3.0)",
                ));
            }
            if root.is_within(grant) {
                return Err(MxcError::policy_shape(
                    "a read-only grant contains a writable root",
                ));
            }
        }
        for file in &rw_files {
            if grant.is_within(file) || file.is_within(grant) {
                return Err(MxcError::policy_shape(
                    "a read-only grant overlaps a writable file",
                ));
            }
        }
        for target in &protected_targets {
            if grant.is_within(target) || target.is_within(grant) {
                return Err(MxcError::policy_shape(
                    "a read-only grant overlaps a protected top-level path",
                ));
            }
        }
    }

    // ---- caller-requested deny_write_paths (read-only validation) ----------
    let mut caller_denied: Vec<VerifiedAbsPath> = Vec::new();
    for path in &spec.deny_write_paths {
        let verified = parse_path(path, "deny_write_paths entry")?;
        if verified.is_root() {
            return Err(MxcError::policy_shape("a volume root cannot be denied"));
        }
        for root in &rw_dirs {
            if verified == *root {
                return Err(MxcError::policy_shape(
                    "a deny path equals a writable root",
                ));
            }
            if verified.is_within(root) && !verified.is_direct_child_of(root) {
                return Err(MxcError::policy_shape(
                    "a deny path nested below a writable root is bypassable in MXC v1.3.0 (#1822); only direct children of a writable root are accepted",
                ));
            }
            if root.is_within(&verified) {
                return Err(MxcError::policy_shape(
                    "a deny path contains a writable root; child grants would re-open it",
                ));
            }
        }
        match std::fs::symlink_metadata(verified.as_path()) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(MxcError::policy_shape(
                    "a deny path must not be a symlink or reparse point",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(MxcError::policy_validation(
                    "deny_write_paths entry does not exist; refusing to emit an MXC deny without an existing target or managed placeholder",
                ));
            }
            Err(error) => {
                return Err(MxcError::policy_validation(format!(
                    "inspecting deny path failed: {error}"
                )));
            }
        }
        push_unique(&mut caller_denied, verified);
    }

    // Existing credential directories are denied explicitly (overriding the
    // implicit ALL_APPLICATION_PACKAGES read baseline). Missing candidates
    // outside every grant cannot be created by the sandbox; a missing direct
    // child of a writable root is placeholder-backed and still denied.
    let mut credential_denied: Vec<VerifiedAbsPath> = Vec::new();
    let mut missing_credential_placeholders: Vec<VerifiedAbsPath> = Vec::new();
    for candidate in &credential_candidates {
        let inside_grant = rw_dirs.iter().any(|root| candidate.is_within(root));
        match std::fs::symlink_metadata(candidate.as_path()) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(MxcError::policy_shape(
                    "credential directory is a symlink or reparse point; refusing unsafe shape",
                ));
            }
            Ok(_) => push_unique(&mut credential_denied, candidate.clone()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if inside_grant {
                    push_unique(&mut credential_denied, candidate.clone());
                    missing_credential_placeholders.push(candidate.clone());
                }
            }
            Err(error) => {
                return Err(MxcError::policy_validation(format!(
                    "inspecting credential directory failed: {error}"
                )));
            }
        }
    }

    let mut readonly: Vec<VerifiedAbsPath> = Vec::new();
    for path in explicit_ro {
        push_unique(&mut readonly, path);
    }
    for path in protected_ro {
        push_unique(&mut readonly, path);
    }
    let mut denied: Vec<VerifiedAbsPath> = Vec::new();
    for path in manifest_denied
        .into_iter()
        .chain(credential_denied)
        .chain(caller_denied)
    {
        push_unique(&mut denied, path);
    }

    // No grant may equal or sit below any protected/denied target.
    let mut grants: Vec<&VerifiedAbsPath> = Vec::new();
    grants.extend(rw_dirs.iter());
    grants.extend(rw_files.iter());
    // Manifest read-only targets are not "grants" for this check; they are
    // allowed to sit directly below their own writable root.
    for path in &readonly {
        if !protected_targets.contains(path) {
            grants.push(path);
        }
    }
    for grant in grants {
        for target in protected_targets.iter().chain(denied.iter()) {
            if grant.is_within(target) {
                return Err(MxcError::policy_shape(
                    "an authorization lies inside a protected or denied path; refusing to emit a policy that re-opens protected descendants",
                ));
            }
        }
    }

    // ---- explicit environment ---------------------------------------------
    let env_entries = env.entries().to_vec();
    for required in ["SYSTEMROOT", "LOCALAPPDATA"] {
        if !env_entries
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case(required))
        {
            return Err(MxcError::environment_invalid(format!(
                "explicit environment is missing required variable {required}"
            )));
        }
    }

    // ---- working directory ------------------------------------------------
    let cwd_verified = parse_path(&cwd, "working directory")?;
    match std::fs::symlink_metadata(cwd_verified.as_path()) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(MxcError::policy_shape(
                "working directory must not be a symlink or reparse point",
            ));
        }
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(MxcError::policy_validation(
                "working directory is not a directory",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(MxcError::policy_validation(
                "working directory does not exist",
            ));
        }
        Err(error) => {
            return Err(MxcError::policy_validation(format!(
                "inspecting working directory failed: {error}"
            )));
        }
    }
    let cwd_authorized = rw_dirs.iter().any(|root| cwd_verified.is_within(root))
        || readonly.iter().any(|root| cwd_verified.is_within(root));
    if !cwd_authorized {
        return Err(MxcError::policy_validation(
            "working directory is not inside any authorized writable or read-only root",
        ));
    }
    if denied.iter().any(|deny| cwd_verified.is_within(deny)) {
        return Err(MxcError::policy_shape(
            "working directory lies inside a denied path",
        ));
    }

    // ---- all validation passed: only now create managed placeholders ------
    for target in &missing_placeholders {
        std::fs::create_dir(target.as_path()).map_err(|error| {
            MxcError::policy_validation(format!(
                "creating placeholder for protected entry failed: {error}"
            ))
        })?;
    }
    for target in &missing_credential_placeholders {
        std::fs::create_dir(target.as_path()).map_err(|error| {
            MxcError::policy_validation(format!(
                "creating placeholder for a credential directory failed: {error}"
            ))
        })?;
    }

    Ok(PreparedPlan {
        command_line,
        cwd: cwd_verified,
        env: env_entries,
        readwrite: rw_dirs.into_iter().chain(rw_files).collect(),
        readonly,
        denied,
        network: spec.network,
        timeout,
        timeout_ms,
        cancel,
        redactions,
    })
}
