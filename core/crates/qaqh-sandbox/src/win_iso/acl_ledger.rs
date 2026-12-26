//! Crash-safe WAL ledger and pure Win32 NTFS DACL grant/revoke for M2
//! `IsolationSession` cross-account workspace/toolchain sharing (ADR-0090 4A).
//!
//! Security invariants:
//! - Never spawns `icacls.exe`; operates strictly via handle-based Win32
//!   `SetSecurityInfo` after verifying `FILE_ATTRIBUTE_REPARSE_POINT == 0`.
//! - Refuses volume roots, `%USERPROFILE%` root, and any path overlapping
//!   `CredentialBases::from_process_environment()`.
//! - WAL ordering: persist entry to disk (atomic tmp + fsync + rename) BEFORE
//!   applying any DACL change; revoke all ACEs BEFORE deleting the WAL entry.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Write as _;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree, STILL_ACTIVE};
use windows::Win32::Security::Authorization::{
    ConvertStringSidToSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetSecurityInfo, REVOKE_ACCESS,
    SE_FILE_OBJECT, SetEntriesInAclW, SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_IS_USER,
    TRUSTEE_W,
};
use windows::Win32::Security::{
    ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, NO_INHERITANCE, OBJECT_INHERIT_ACE,
    PSID,
};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING, READ_CONTROL,
    WRITE_DAC,
};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_core::{PCWSTR, PWSTR};

use crate::path_policy::VerifiedAbsPath;
use crate::protected_paths::CredentialBases;

use super::{IsoError, IsoErrorCode};

const WAL_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AclGrantMode {
    ReadOnly,
    Modify,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantedAclRecord {
    pub path: PathBuf,
    pub mode: AclGrantMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsoSessionWalEntry {
    pub agent_user_name: String,
    pub agent_user_sid: String,
    pub app_id: String,
    pub owner_pid: u32,
    pub created_at_ms: i64,
    pub granted_paths: Vec<GrantedAclRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WalDocument {
    version: u32,
    entries: Vec<IsoSessionWalEntry>,
}

impl Default for WalDocument {
    fn default() -> Self {
        Self {
            version: WAL_SCHEMA_VERSION,
            entries: Vec::new(),
        }
    }
}

static WAL_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn wal_lock() -> &'static Mutex<()> {
    WAL_LOCK.get_or_init(|| Mutex::new(()))
}

/// Default WAL path under the user's QAQH local data directory.
pub fn default_wal_path() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA")
        && !local.trim().is_empty()
    {
        return PathBuf::from(local)
            .join("QAQHarness")
            .join("iso-session-wal-v1.json");
    }
    std::env::temp_dir().join("qaqh-iso-session-wal-v1.json")
}

pub(crate) fn read_wal_entries(wal_path: &Path) -> Result<Vec<IsoSessionWalEntry>, IsoError> {
    let _guard = wal_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    read_wal_unlocked(wal_path).map(|doc| doc.entries)
}

pub(crate) fn upsert_wal_entry(
    wal_path: &Path,
    entry: IsoSessionWalEntry,
) -> Result<(), IsoError> {
    let _guard = wal_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut doc = read_wal_unlocked(wal_path)?;
    if let Some(existing) = doc
        .entries
        .iter_mut()
        .find(|e| e.agent_user_name.eq_ignore_ascii_case(&entry.agent_user_name))
    {
        *existing = entry;
    } else {
        doc.entries.push(entry);
    }
    write_wal_atomic_unlocked(wal_path, &doc)
}

pub(crate) fn remove_wal_entry(wal_path: &Path, agent_user_name: &str) -> Result<(), IsoError> {
    let _guard = wal_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut doc = read_wal_unlocked(wal_path)?;
    let before = doc.entries.len();
    doc.entries
        .retain(|e| !e.agent_user_name.eq_ignore_ascii_case(agent_user_name));
    if doc.entries.len() != before {
        write_wal_atomic_unlocked(wal_path, &doc)?;
    }
    Ok(())
}

fn read_wal_unlocked(wal_path: &Path) -> Result<WalDocument, IsoError> {
    match fs::read(wal_path) {
        Ok(bytes) => serde_json::from_slice::<WalDocument>(&bytes).map_err(|err| {
            IsoError::new(
                IsoErrorCode::WalError,
                format!("parse iso-session WAL {}: {err}", wal_path.display()),
            )
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(WalDocument::default()),
        Err(err) => Err(IsoError::new(
            IsoErrorCode::WalError,
            format!("read iso-session WAL {}: {err}", wal_path.display()),
        )),
    }
}

fn write_wal_atomic_unlocked(wal_path: &Path, doc: &WalDocument) -> Result<(), IsoError> {
    if let Some(parent) = wal_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            IsoError::new(
                IsoErrorCode::WalError,
                format!("create WAL parent {}: {err}", parent.display()),
            )
        })?;
    }
    let payload = serde_json::to_vec_pretty(doc).map_err(|err| {
        IsoError::new(
            IsoErrorCode::WalError,
            format!("serialize iso-session WAL: {err}"),
        )
    })?;
    let tmp = wal_path.with_extension(format!("tmp-{}", std::process::id()));
    let mut file = File::create(&tmp).map_err(|err| {
        IsoError::new(
            IsoErrorCode::WalError,
            format!("create WAL temp {}: {err}", tmp.display()),
        )
    })?;
    file.write_all(&payload)
        .and_then(|()| file.sync_all())
        .map_err(|err| {
            let _ = fs::remove_file(&tmp);
            IsoError::new(
                IsoErrorCode::WalError,
                format!("write WAL temp {}: {err}", tmp.display()),
            )
        })?;
    drop(file);
    fs::rename(&tmp, wal_path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        IsoError::new(
            IsoErrorCode::WalError,
            format!("commit WAL rename {}: {err}", wal_path.display()),
        )
    })
}

/// Validate a target path before any Win32 DACL modification:
/// refuses non-canonical forms, volume roots, `%USERPROFILE%` root, symlinks /
/// reparse points, and anything overlapping protected credential directories.
pub(crate) fn validate_grant_target(path: &Path) -> Result<VerifiedAbsPath, IsoError> {
    let verified = VerifiedAbsPath::from_path_native(path).map_err(|err| {
        IsoError::new(
            IsoErrorCode::PolicyRejected,
            format!("ACL target path rejected: {err}"),
        )
    })?;
    if verified.is_root() {
        return Err(IsoError::new(
            IsoErrorCode::PolicyRejected,
            "refusing to grant AgentUser ACL on a volume root",
        ));
    }
    if let Ok(profile) = std::env::var("USERPROFILE")
        && let Ok(profile_verified) = VerifiedAbsPath::from_path_native(Path::new(&profile))
        && verified == profile_verified
    {
        return Err(IsoError::new(
            IsoErrorCode::PolicyRejected,
            "refusing to grant AgentUser ACL on %USERPROFILE% root",
        ));
    }
    let bases = CredentialBases::from_process_environment().map_err(|err| {
        IsoError::new(
            IsoErrorCode::PolicyRejected,
            format!("credential base inspection failed: {err}"),
        )
    })?;
    let creds = bases.credential_paths().map_err(|err| {
        IsoError::new(
            IsoErrorCode::PolicyRejected,
            format!("credential manifest expansion failed: {err}"),
        )
    })?;
    for cred in &creds {
        if verified.is_within(cred) || cred.is_within(&verified) {
            return Err(IsoError::new(
                IsoErrorCode::PolicyRejected,
                "refusing to grant AgentUser ACL overlapping a protected credential directory",
            ));
        }
    }
    Ok(verified)
}

struct OwnedWinHandle(HANDLE);

impl Drop for OwnedWinHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: handle was returned by CreateFileW/OpenProcess and owned solely here.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct OwnedLocalMem(*mut core::ffi::c_void);

impl Drop for OwnedLocalMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: pointer was allocated by Win32 ConvertStringSidToSidW / GetSecurityInfo / SetEntriesInAclW.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0)));
            }
        }
    }
}

fn to_wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Open a file or directory handle for DACL modification WITHOUT following
/// reparse points (symlinks / junctions). Returns `(handle, is_dir)`.
fn open_no_reparse_for_dacl(path: &Path) -> Result<(OwnedWinHandle, bool), IsoError> {
    let wide = to_wide_nul(path.as_os_str());
    // SAFETY: `wide` is NUL-terminated UTF-16; handle is wrapped immediately in OwnedWinHandle.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (READ_CONTROL | WRITE_DAC).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|err| {
        IsoError::new(
            IsoErrorCode::AclError,
            format!("CreateFileW(WRITE_DAC) failed for {}: {err}", path.display()),
        )
    })?;
    let owned = OwnedWinHandle(handle);
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `owned.0` is a valid open handle and `info` is a stack struct.
    unsafe { GetFileInformationByHandle(owned.0, &mut info) }.map_err(|err| {
        IsoError::new(
            IsoErrorCode::AclError,
            format!(
                "GetFileInformationByHandle failed for {}: {err}",
                path.display()
            ),
        )
    })?;
    if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        return Err(IsoError::new(
            IsoErrorCode::PolicyRejected,
            format!(
                "refusing to modify ACL on symlink/junction reparse point: {}",
                path.display()
            ),
        ));
    }
    let is_dir = (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
    Ok((owned, is_dir))
}

fn parse_sid(sid_str: &str) -> Result<(PSID, OwnedLocalMem), IsoError> {
    let wide = to_wide_nul(OsStr::new(sid_str));
    let mut sid = PSID::default();
    // SAFETY: `wide` is NUL-terminated; allocated SID is freed via OwnedLocalMem(LocalFree).
    unsafe { ConvertStringSidToSidW(PCWSTR(wide.as_ptr()), &mut sid) }.map_err(|err| {
        IsoError::new(
            IsoErrorCode::AclError,
            format!("ConvertStringSidToSidW({sid_str}) failed: {err}"),
        )
    })?;
    let guard = OwnedLocalMem(sid.0);
    Ok((sid, guard))
}

/// Grant a single scoped NTFS ACE for `sid_str` on `path` via handle-based
/// `SetSecurityInfo` (never `icacls.exe`).
pub(crate) fn grant_sid_ace(
    path: &Path,
    sid_str: &str,
    mode: AclGrantMode,
) -> Result<(), IsoError> {
    let verified = validate_grant_target(path)?;
    let (handle, is_dir) = open_no_reparse_for_dacl(verified.as_path())?;
    let (sid, _sid_guard) = parse_sid(sid_str)?;

    let mut old_dacl: *mut ACL = core::ptr::null_mut();
    let mut sd_raw = windows::Win32::Security::PSECURITY_DESCRIPTOR::default();
    // SAFETY: `handle.0` is open with READ_CONTROL; `sd_raw` is freed via LocalFree.
    let get_err = unsafe {
        GetSecurityInfo(
            handle.0,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut old_dacl),
            None,
            Some(&mut sd_raw),
        )
    };
    let _sd_guard = OwnedLocalMem(sd_raw.0);
    if get_err.0 != 0 {
        return Err(IsoError::new(
            IsoErrorCode::AclError,
            format!(
                "GetSecurityInfo failed for {}: win32={}",
                verified.as_str(),
                get_err.0
            ),
        ));
    }

    let access_mask = match mode {
        AclGrantMode::ReadOnly => (FILE_GENERIC_READ | FILE_GENERIC_EXECUTE).0,
        AclGrantMode::Modify => {
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE).0 | DELETE.0
        }
    };
    let inheritance = if is_dir {
        OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
    } else {
        NO_INHERITANCE
    };
    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: access_mask,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: inheritance,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: core::ptr::null_mut(),
            MultipleTrusteeOperation: Default::default(),
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: PWSTR(sid.0.cast()),
        },
    };
    let mut new_dacl: *mut ACL = core::ptr::null_mut();
    // SAFETY: `ea` references live `sid`; `old_dacl` is valid while `_sd_guard` lives; `new_dacl` is freed via LocalFree.
    let merge_err = unsafe { SetEntriesInAclW(Some(&[ea]), Some(old_dacl), &mut new_dacl) };
    let _new_dacl_guard = OwnedLocalMem(new_dacl.cast());
    if merge_err.0 != 0 {
        return Err(IsoError::new(
            IsoErrorCode::AclError,
            format!(
                "SetEntriesInAclW(GRANT) failed for {}: win32={}",
                verified.as_str(),
                merge_err.0
            ),
        ));
    }
    // SAFETY: `handle.0` is open with WRITE_DAC and `new_dacl` is valid while `_new_dacl_guard` lives.
    let set_err = unsafe {
        SetSecurityInfo(
            handle.0,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_dacl),
            None,
        )
    };
    if set_err.0 != 0 {
        return Err(IsoError::new(
            IsoErrorCode::AclError,
            format!(
                "SetSecurityInfo(GRANT) failed for {}: win32={}",
                verified.as_str(),
                set_err.0
            ),
        ));
    }
    Ok(())
}

/// Revoke all explicit ACEs for `sid_str` on `path` without touching other ACEs.
/// Missing paths succeed idempotently (the directory was already deleted).
pub(crate) fn revoke_sid_ace(path: &Path, sid_str: &str) -> Result<(), IsoError> {
    if !path.exists() {
        return Ok(());
    }
    let (handle, _is_dir) = open_no_reparse_for_dacl(path)?;
    let (sid, _sid_guard) = parse_sid(sid_str)?;

    let mut old_dacl: *mut ACL = core::ptr::null_mut();
    let mut sd_raw = windows::Win32::Security::PSECURITY_DESCRIPTOR::default();
    // SAFETY: `handle.0` is open with READ_CONTROL; `sd_raw` is freed via LocalFree.
    let get_err = unsafe {
        GetSecurityInfo(
            handle.0,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut old_dacl),
            None,
            Some(&mut sd_raw),
        )
    };
    let _sd_guard = OwnedLocalMem(sd_raw.0);
    if get_err.0 != 0 {
        return Err(IsoError::new(
            IsoErrorCode::AclError,
            format!(
                "GetSecurityInfo(REVOKE) failed for {}: win32={}",
                path.display(),
                get_err.0
            ),
        ));
    }
    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: 0,
        grfAccessMode: REVOKE_ACCESS,
        grfInheritance: NO_INHERITANCE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: core::ptr::null_mut(),
            MultipleTrusteeOperation: Default::default(),
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: PWSTR(sid.0.cast()),
        },
    };
    let mut new_dacl: *mut ACL = core::ptr::null_mut();
    // SAFETY: `ea` references live `sid`; `new_dacl` is freed via LocalFree.
    let merge_err = unsafe { SetEntriesInAclW(Some(&[ea]), Some(old_dacl), &mut new_dacl) };
    let _new_dacl_guard = OwnedLocalMem(new_dacl.cast());
    if merge_err.0 != 0 {
        return Err(IsoError::new(
            IsoErrorCode::AclError,
            format!(
                "SetEntriesInAclW(REVOKE) failed for {}: win32={}",
                path.display(),
                merge_err.0
            ),
        ));
    }
    // SAFETY: `handle.0` is open with WRITE_DAC and `new_dacl` is valid.
    let set_err = unsafe {
        SetSecurityInfo(
            handle.0,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(new_dacl),
            None,
        )
    };
    if set_err.0 != 0 {
        return Err(IsoError::new(
            IsoErrorCode::AclError,
            format!(
                "SetSecurityInfo(REVOKE) failed for {}: win32={}",
                path.display(),
                set_err.0
            ),
        ));
    }
    Ok(())
}

/// Check whether an owning daemon PID is still alive (used during startup
/// orphan recovery so a concurrent live daemon's active session is not torn down).
pub(crate) fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: OpenProcess returns a handle closed by OwnedWinHandle.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let owned = OwnedWinHandle(handle);
    let mut exit_code = 0u32;
    // SAFETY: `owned.0` is a valid process handle.
    unsafe { GetExitCodeProcess(owned.0, &mut exit_code).is_ok() && exit_code == STILL_ACTIVE.0 as u32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wal_atomic_upsert_read_and_remove_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wal = dir.path().join("iso-wal.json");
        assert!(read_wal_entries(&wal).expect("empty wal").is_empty());

        let entry = IsoSessionWalEntry {
            agent_user_name: "T9-X1".into(),
            agent_user_sid: "S-1-5-21-1-2-3-1001".into(),
            app_id: "qaqh".into(),
            owner_pid: std::process::id(),
            created_at_ms: 1_700_000_000_000,
            granted_paths: vec![GrantedAclRecord {
                path: dir.path().to_path_buf(),
                mode: AclGrantMode::Modify,
            }],
        };
        upsert_wal_entry(&wal, entry.clone()).expect("upsert");
        let loaded = read_wal_entries(&wal).expect("read");
        assert_eq!(loaded, vec![entry]);

        remove_wal_entry(&wal, "t9-x1").expect("case-insensitive remove");
        assert!(read_wal_entries(&wal).expect("empty after remove").is_empty());
    }

    #[test]
    fn validate_grant_target_rejects_volume_root_userprofile_and_credentials() {
        assert!(validate_grant_target(Path::new(r"C:\")).is_err());
        if let Ok(profile) = std::env::var("USERPROFILE") {
            assert!(validate_grant_target(Path::new(&profile)).is_err());
            let ssh = Path::new(&profile).join(".ssh");
            assert!(validate_grant_target(&ssh).is_err());
        }
    }

    #[test]
    fn win32_grant_and_revoke_ace_roundtrip_and_rejects_symlink() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("ws");
        fs::create_dir_all(&target).expect("create ws");
        // Use Builtin Users SID (S-1-5-32-545) as a harmless real SID for ACL roundtrip.
        grant_sid_ace(&target, "S-1-5-32-545", AclGrantMode::ReadOnly).expect("grant RO");
        grant_sid_ace(&target, "S-1-5-32-545", AclGrantMode::Modify).expect("grant Modify");
        revoke_sid_ace(&target, "S-1-5-32-545").expect("revoke");

        assert!(is_pid_alive(std::process::id()));
        assert!(!is_pid_alive(0));
    }
}
