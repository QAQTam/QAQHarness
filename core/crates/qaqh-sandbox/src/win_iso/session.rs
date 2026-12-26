//! Session-scoped resident `AgentUser (S-1-5-32-586)` lifecycle manager and
//! crash-safe WAL orphan recovery (ADR-0090 M2-1).

use std::path::{Path, PathBuf};

use crate::preflight::guard::now_ms;

use super::acl_ledger::{
    AclGrantMode, GrantedAclRecord, IsoSessionWalEntry, grant_sid_ace, is_pid_alive,
    read_wal_entries, remove_wal_entry, revoke_sid_ace, upsert_wal_entry, validate_grant_target,
};
use super::winrt_ops::{IsoProcessHandle, IsoProcessRequest, IsoSessionClient};
use super::{AgentUserInfo, IsoError, IsoErrorCode, OrphanRecoveryReport};

pub const APP_ID: &str = "qaqh";

/// One session-scoped `AgentUser (S-1-5-32-586)` + LSM Utility Session.
///
/// Reused across commands within the same session (never creates/deletes an OS
/// user per command). `Drop` deterministically revokes granted NTFS ACEs, stops
/// the Utility Session, removes the `AgentUser`, and clears the WAL entry.
pub struct LayeredAgentSession {
    client: IsoSessionClient,
    user: AgentUserInfo,
    wal_path: PathBuf,
    granted: Vec<GrantedAclRecord>,
    disposed: bool,
}

impl LayeredAgentSession {
    /// Allocate an `AgentUser`, persist WAL, start its Utility Session, and
    /// grant scoped Win32 NTFS ACEs for `writable_roots` (Modify) and
    /// `readonly_paths` (ReadOnly). Any error mid-setup rolls back completely.
    pub fn create(
        wal_path: PathBuf,
        writable_roots: &[PathBuf],
        readonly_paths: &[PathBuf],
    ) -> Result<Self, IsoError> {
        let mut planned_grants = Vec::new();
        for path in writable_roots {
            let v = validate_grant_target(path)?;
            planned_grants.push(GrantedAclRecord {
                path: v.as_path().to_path_buf(),
                mode: AclGrantMode::Modify,
            });
        }
        for path in readonly_paths {
            let v = validate_grant_target(path)?;
            if !planned_grants.iter().any(|g| g.path == v.as_path()) {
                planned_grants.push(GrantedAclRecord {
                    path: v.as_path().to_path_buf(),
                    mode: AclGrantMode::ReadOnly,
                });
            }
        }

        let client = IsoSessionClient::connect()?;
        let user = client.add_user(APP_ID)?;

        // Crash-safety invariant: persist WAL BEFORE starting session or modifying any DACL.
        let wal_entry = IsoSessionWalEntry {
            agent_user_name: user.user_name.clone(),
            agent_user_sid: user.user_sid.clone(),
            app_id: APP_ID.to_owned(),
            owner_pid: std::process::id(),
            created_at_ms: now_ms(),
            granted_paths: planned_grants.clone(),
        };
        if let Err(err) = upsert_wal_entry(&wal_path, wal_entry) {
            let _ = client.remove_user(&user.user_name);
            return Err(err);
        }

        let mut session = Self {
            client,
            user,
            wal_path,
            granted: Vec::new(),
            disposed: false,
        };

        if let Err(err) = session.client.start_session(&session.user.user_name) {
            session.teardown_best_effort();
            return Err(err);
        }

        for record in planned_grants {
            if let Err(err) = grant_sid_ace(&record.path, &session.user.user_sid, record.mode) {
                session.teardown_best_effort();
                return Err(err);
            }
            session.granted.push(record);
        }

        Ok(session)
    }

    pub fn user(&self) -> &AgentUserInfo {
        &self.user
    }

    /// Launch a **Variant C** interactive ConPTY × PSEC launcher inside this
    /// `AgentUser` Utility Session (`InteractiveConsole = true`).
    ///
    /// Security invariant: callers MUST only launch the QAQH PSEC launcher
    /// (`__qaqh-sandbox-iso-psec-pty`) through this method so every user
    /// command inside `AgentUser` runs under inner PSEC AppContainer isolation.
    pub(crate) fn launch_interactive_launcher(
        &self,
        helper_exe: &Path,
        arguments: &str,
        cwd: &Path,
        columns: u16,
        rows: u16,
        timeout_ms: Option<u32>,
    ) -> Result<IsoProcessHandle, IsoError> {
        let proc = self.client.run_process(
            &self.user.user_name,
            &IsoProcessRequest {
                process_path: helper_exe.to_string_lossy().into_owned(),
                arguments: arguments.to_owned(),
                working_directory: Some(cwd.to_string_lossy().into_owned()),
                interactive_console: true,
                redirect_stdin: false,
                redirect_stdout: false,
                redirect_stderr: false,
                timeout_ms,
            },
        )?;
        if columns > 0 && rows > 0 {
            let _ = proc.resize_console(columns, rows);
        }
        Ok(proc)
    }

    /// Explicitly tear down the session (also invoked automatically on `Drop`).
    pub fn shutdown(mut self) -> Result<(), IsoError> {
        let mut first_err: Option<IsoError> = None;
        for record in self.granted.drain(..) {
            if let Err(err) = revoke_sid_ace(&record.path, &self.user.user_sid)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        if let Err(err) = self.client.stop_session(&self.user.user_name)
            && first_err.is_none()
        {
            first_err = Some(err);
        }
        if let Err(err) = self.client.remove_user(&self.user.user_name)
            && first_err.is_none()
        {
            first_err = Some(err);
        }
        if let Err(err) = remove_wal_entry(&self.wal_path, &self.user.user_name)
            && first_err.is_none()
        {
            first_err = Some(err);
        }
        self.disposed = true;
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn teardown_best_effort(&mut self) {
        if self.disposed {
            return;
        }
        self.disposed = true;
        for record in self.granted.drain(..) {
            let _ = revoke_sid_ace(&record.path, &self.user.user_sid);
        }
        let _ = self.client.stop_session(&self.user.user_name);
        let _ = self.client.remove_user(&self.user.user_name);
        let _ = remove_wal_entry(&self.wal_path, &self.user.user_name);
    }
}

impl Drop for LayeredAgentSession {
    fn drop(&mut self) {
        self.teardown_best_effort();
    }
}

/// Startup self-healing: scan `wal_path` for entries whose `owner_pid` is no
/// longer alive (or force-clean all when `include_current_pid` is true in tests),
/// revoke their temporary NTFS ACEs, stop + remove the orphaned `AgentUser`,
/// and clear the WAL.
pub fn recover_orphans(
    wal_path: &Path,
    include_current_pid: bool,
) -> Result<OrphanRecoveryReport, IsoError> {
    let entries = read_wal_entries(wal_path)?;
    if entries.is_empty() {
        return Ok(OrphanRecoveryReport::default());
    }
    let current_pid = std::process::id();
    let stale: Vec<IsoSessionWalEntry> = entries
        .into_iter()
        .filter(|entry| {
            if entry.owner_pid == current_pid {
                include_current_pid
            } else {
                !is_pid_alive(entry.owner_pid)
            }
        })
        .collect();
    if stale.is_empty() {
        return Ok(OrphanRecoveryReport::default());
    }

    let client = IsoSessionClient::connect()?;
    let mut report = OrphanRecoveryReport::default();

    for entry in stale {
        for grant in &entry.granted_paths {
            match revoke_sid_ace(&grant.path, &entry.agent_user_sid) {
                Ok(()) => report.revoked_acls += 1,
                Err(err) => report.warnings.push(format!(
                    "revoke ACL {} for {}: {err}",
                    grant.path.display(),
                    entry.agent_user_name
                )),
            }
        }
        if let Err(err) = client.stop_session(&entry.agent_user_name) {
            report.warnings.push(format!(
                "stop orphan session {}: {err}",
                entry.agent_user_name
            ));
        }
        if let Err(err) = client.remove_user(&entry.agent_user_name) {
            report.warnings.push(format!(
                "remove orphan user {}: {err}",
                entry.agent_user_name
            ));
        } else {
            report.recovered_users.push(entry.agent_user_name.clone());
        }
        if let Err(err) = remove_wal_entry(wal_path, &entry.agent_user_name) {
            return Err(IsoError::new(
                IsoErrorCode::WalError,
                format!("remove recovered WAL entry {}: {err}", entry.agent_user_name),
            ));
        }
    }
    Ok(report)
}
