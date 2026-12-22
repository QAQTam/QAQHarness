use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const DATA_ROOT_MARKER: &str = ".qaqh-data-root.json";

macro_rules! qaqh_ua_version {
    () => {
        env!("QAQH_BUILD_VERSION")
    };
}

pub const QAQH_UA_VERSION: &str = qaqh_ua_version!();

pub const QAQH_USER_AGENT: &str = concat!("qaqharness/", qaqh_ua_version!(), "/");

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataRootMarker {
    pub format_version: u32,
    pub product: String,
    pub canonical_root: String,
    pub owner_home: String,
    pub root_id: String,
}

pub fn home_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default()
    } else {
        std::env::var("HOME").map(PathBuf::from).unwrap_or_default()
    }
}

pub fn data_dir() -> PathBuf {
    if let Some(root) = data_root_override() {
        return root;
    }
    if let Ok(dir) = std::env::var("QAQH_DATA_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    if cfg!(windows) {
        home_dir().join(".qaqh")
    } else {
        std::env::var("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| home_dir().join(".config"))
            .join("qaqh")
    }
}

static DATA_ROOT_OVERRIDE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

pub struct DataRootOverride {
    previous: Option<PathBuf>,
}

impl Drop for DataRootOverride {
    fn drop(&mut self) {
        if let Ok(mut slot) = DATA_ROOT_OVERRIDE.lock() {
            *slot = self.previous.take();
        }
    }
}

pub fn push_data_root(root: impl AsRef<Path>) -> Result<DataRootOverride, String> {
    let root = root.as_ref();
    if root.as_os_str().is_empty() {
        return Err("data root override must not be empty".to_string());
    }
    let mut slot = DATA_ROOT_OVERRIDE
        .lock()
        .map_err(|_| "data root override lock poisoned".to_string())?;
    let previous = slot.replace(root.to_path_buf());
    Ok(DataRootOverride { previous })
}

pub fn data_root_is_pinned() -> bool {
    data_root_override().is_some()
}

fn data_root_override() -> Option<PathBuf> {
    DATA_ROOT_OVERRIDE
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
}

pub fn ensure_data_root() -> io::Result<PathBuf> {
    let root = data_dir();
    if root.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "QAQ-Harness data root is empty",
        ));
    }
    let pinned = data_root_is_pinned();
    let owner_home_opt = if pinned {
        canonical_home().ok()
    } else {
        let home = canonical_home()?;
        validate_data_root_location(&root, &home)?;
        Some(home)
    };
    fs::create_dir_all(&root)?;
    reject_link(&root)?;
    let canonical_root = fs::canonicalize(&root)?;
    let owner_home = owner_home_opt.unwrap_or_else(|| canonical_root.clone());
    let marker_path = canonical_root.join(DATA_ROOT_MARKER);
    if marker_path.exists() {
        return verify_data_root(&canonical_root);
    }

    write_data_root_marker(&canonical_root, &owner_home)?;
    verify_data_root_paths(&canonical_root, &canonical_root, &owner_home)
}

fn write_data_root_marker(canonical_root: &Path, owner_home: &Path) -> io::Result<()> {
    let canonical_root_text = normalized_path_text(canonical_root);
    let owner_home = normalized_path_text(owner_home);
    let marker = DataRootMarker {
        format_version: 1,
        product: "QAQ-Harness".into(),
        root_id: data_root_id(&canonical_root_text, &owner_home),
        canonical_root: canonical_root_text,
        owner_home,
    };
    write_data_root_marker_at(canonical_root, &marker)
}

fn write_data_root_marker_at(canonical_root: &Path, marker: &DataRootMarker) -> io::Result<()> {
    let marker_path = canonical_root.join(DATA_ROOT_MARKER);
    let temporary = canonical_root.join(".qaqh-data-root.json.qaqh-new");
    fs::write(
        &temporary,
        serde_json::to_vec_pretty(marker).map_err(invalid_data)?,
    )?;
    fs::rename(&temporary, &marker_path)?;
    Ok(())
}

pub fn verify_data_root(root: &Path) -> io::Result<PathBuf> {
    if root.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "QAQ-Harness data root is empty",
        ));
    }
    reject_link(root)?;
    let configured = data_dir();
    let pinned = data_root_is_pinned();
    let owner_home_opt = if pinned {
        canonical_home().ok()
    } else {
        let home = canonical_home()?;
        validate_data_root_location(&configured, &home)?;
        Some(home)
    };
    let expected = fs::canonicalize(configured)?;
    let canonical = fs::canonicalize(root)?;
    let owner_home = owner_home_opt.unwrap_or_else(|| expected.clone());
    verify_data_root_paths(&canonical, &expected, &owner_home)
}

fn validate_data_root_location(root: &Path, owner_home: &Path) -> io::Result<()> {

    if test_data_root_allowed() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        let expected = owner_home.join(".qaqh");
        let parent = root.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "QAQ-Harness data root has no parent directory",
            )
        })?;
        let canonical_parent = fs::canonicalize(parent)?;
        if normalized_path_text(&canonical_parent) != normalized_path_text(owner_home)
            || root
                .file_name()
                .is_none_or(|name| !name.eq_ignore_ascii_case(".qaqh"))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "QAQ-Harness data root must be the current user's direct .qaqh directory: {}",
                    expected.display()
                ),
            ));
        }
    }
    #[cfg(not(windows))]
    {
        let parent = root.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "QAQ-Harness data root has no parent directory",
            )
        })?;
        if parent.parent().is_none() || root.file_name().is_none_or(|name| name != "qaqh") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("unsafe QAQ-Harness data root '{}'", root.display()),
            ));
        }
        let _ = owner_home;
    }
    Ok(())
}

fn verify_data_root_paths(
    canonical: &Path,
    expected: &Path,
    owner_home: &Path,
) -> io::Result<PathBuf> {
    if normalized_path_text(canonical) != normalized_path_text(expected) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "data root '{}' is not the current QAQ-Harness data directory",
                canonical.display()
            ),
        ));
    }
    reject_link(canonical)?;
    let marker_path = canonical.join(DATA_ROOT_MARKER);
    reject_link(&marker_path)?;
    let marker: DataRootMarker =
        serde_json::from_slice(&fs::read(&marker_path)?).map_err(invalid_data)?;
    let canonical_root = normalized_path_text(canonical);
    let owner_home = normalized_path_text(owner_home);
    if marker.format_version != 1
        || marker.product != "QAQ-Harness"
        || marker.canonical_root != canonical_root
        || marker.owner_home != owner_home
        || marker.root_id != data_root_id(&canonical_root, &owner_home)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "QAQ-Harness data root marker does not match the current user and path",
        ));
    }
    Ok(canonical.to_path_buf())
}

fn test_data_root_allowed() -> bool {
    std::env::var("QAQH_ALLOW_TEST_DATA_ROOT")
        .map(|value| !value.is_empty() && value != "0")
        .unwrap_or(false)
}

fn canonical_home() -> io::Result<PathBuf> {
    let home = home_dir();
    if home.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "user home directory is empty",
        ));
    }
    fs::canonicalize(home)
}

pub fn strip_trailing_separators(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return if raw.starts_with('\\') {
            PathBuf::from("\\")
        } else if raw.starts_with('/') {
            PathBuf::from("/")
        } else {
            path.to_path_buf()
        };
    }
    #[cfg(windows)]
    if trimmed.len() == 2 && trimmed.as_bytes()[0].is_ascii_alphabetic() && trimmed.as_bytes()[1] == b':' {
        return PathBuf::from(format!("{trimmed}\\"));
    }
    PathBuf::from(trimmed)
}

/// Fail-Closed check rejecting symlinks and Windows reparse points (NTFS junctions, etc.).
/// Strips trailing path separators first so POSIX `lstat` cannot be tricked by `"symlink/"`.
pub fn reject_link_or_reparse(path: &Path) -> io::Result<()> {
    let normalized = strip_trailing_separators(path);
    let metadata = fs::symlink_metadata(&normalized)?;
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("linked path is not allowed: {}", path.display()),
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("reparse path is not allowed: {}", path.display()),
            ));
        }
    }
    Ok(())
}

fn reject_link(path: &Path) -> io::Result<()> {
    reject_link_or_reparse(path)
}

pub fn normalized_path_text(path: &Path) -> String {
    let value = path.to_string_lossy().replace('\\', "/");
    let value = if let Some(rest) = value.strip_prefix("//?/UNC/") {
        format!("//{rest}")
    } else {
        value
            .strip_prefix("//?/")
            .map(str::to_owned)
            .unwrap_or(value)
    };
    if cfg!(windows) {
        value.trim_end_matches('/').to_ascii_lowercase()
    } else {
        value.trim_end_matches('/').to_string()
    }
}

pub fn data_root_id(canonical_root: &str, owner_home: &str) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in canonical_root.bytes().chain([0]).chain(owner_home.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("data-{hash:016x}")
}

fn invalid_data(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.toml")
}

pub fn providers_path() -> PathBuf {
    data_dir().join("providers.toml")
}

pub fn daemon_lock_path() -> PathBuf {
    data_dir().join("daemon.lock")
}

pub fn sessions_dir() -> PathBuf {
    data_dir().join("sessions")
}

pub fn default_session_workspace_dir(session_id: &str) -> PathBuf {
    let root = data_dir().join("workspace");
    let session_id = session_id.trim();

    if session_id.is_empty()
        || session_id.contains('/')
        || session_id.contains('\\')
        || session_id == "."
        || session_id == ".."
    {
        return root;
    }
    root.join(session_id)
}

pub fn is_managed_session_workspace(path: &Path) -> bool {
    path.starts_with(data_dir().join("workspace"))
}

pub fn find_on_path(command: &str) -> Option<PathBuf> {
    let path = Path::new(command);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    let base = Path::new(command);
    let candidates: Vec<PathBuf> = if cfg!(windows) && path.extension().is_none() {
        ["exe", "cmd", "bat", "com"]
            .into_iter()
            .map(|extension| base.with_extension(extension))
            .collect()
    } else {
        vec![base.to_path_buf()]
    };
    std::env::split_paths(&path_var).find_map(|dir| {
        candidates
            .iter()
            .map(|candidate| dir.join(candidate))
            .find(|candidate| candidate.is_file())
    })
}

pub fn resolve_command_path(command: &str) -> PathBuf {
    let path = Path::new(command);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    if path
        .parent()
        .is_some_and(|parent| !parent.as_os_str().is_empty())
    {
        return std::env::current_dir().unwrap_or_default().join(path);
    }
    find_on_path(command).unwrap_or_else(|| path.to_path_buf())
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn process_is_running(pid: u32) -> bool {
    use std::os::windows::io::RawHandle;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return false;
    }

    struct HandleGuard(RawHandle);

    impl Drop for HandleGuard {
        fn drop(&mut self) {

            let _closed = unsafe { CloseHandle(self.0) };
        }
    }

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {

        return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
    }
    let guard = HandleGuard(handle);
    let mut exit_code: u32 = 0;

    let queried = unsafe { GetExitCodeProcess(guard.0, std::ptr::addr_of_mut!(exit_code)) };
    if queried == 0 {

        return false;
    }

    exit_code == STILL_ACTIVE as u32
}

#[cfg(not(windows))]
#[allow(unsafe_code)]
pub fn process_is_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let Ok(native) = <libc::pid_t>::try_from(pid) else {

        return false;
    };

    if unsafe { libc::kill(native, 0) } == 0 {
        return true;
    }

    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

pub fn strip_verbatim(path: &Path) -> PathBuf {
    dunce::simplified(path).to_path_buf()
}

pub fn unc_to_legacy(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    path.to_path_buf()
}

pub fn now_utc8() -> String {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    utc8_text_for(dur.as_secs())
}

pub fn utc8_text_for(epoch_secs: u64) -> String {

    let shifted = i64::try_from(epoch_secs)
        .ok()
        .and_then(|secs| secs.checked_add(8 * 3600));
    match shifted.and_then(|secs| chrono::DateTime::from_timestamp(secs, 0)) {
        Some(dt) => dt.format("UTC+8 %Y-%m-%d %H:%M").to_string(),

        None => chrono::DateTime::<chrono::Utc>::MAX_UTC
            .format("UTC+8 %Y-%m-%d %H:%M")
            .to_string(),
    }
}

#[cfg(test)]
mod data_root_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn find_on_path_only_searches_path_and_pins_absolute() {

        let name = if cfg!(windows) { "cmd" } else { "sh" };
        let found = find_on_path(name).expect("system binary must be on PATH");
        assert!(found.is_absolute(), "found={found:?}");

        assert!(resolve_command_path(name).is_absolute());

        let absolute = if cfg!(windows) {
            r"C:\definitely\missing\tool.exe"
        } else {
            "/definitely/missing/tool"
        };
        assert_eq!(resolve_command_path(absolute), PathBuf::from(absolute));
    }

    #[test]
    fn default_session_workspace_dir_stays_under_data_root() {

        let root = data_dir().join("workspace");
        assert_eq!(
            default_session_workspace_dir("01JSESSIONID"),
            root.join("01JSESSIONID")
        );

        for hostile in ["", "   ", "../escape", r"..\\escape", ".", ".."] {
            assert_eq!(
                default_session_workspace_dir(hostile),
                root,
                "id {hostile:?} must not escape the workspace root"
            );
        }
    }

    #[test]
    fn ua_version_tracks_build_version() {
        assert_eq!(qaqh_ua_version!(), env!("QAQH_BUILD_VERSION"));
    }

    #[test]
    fn copied_data_marker_cannot_authorize_another_directory() {
        let root = test_root();
        let home = root.join("home");
        let first = home.join(".qaqh-a");
        let second = home.join(".qaqh-b");
        fs::create_dir_all(&first).expect("create first data root");
        fs::create_dir_all(&second).expect("create second data root");
        let home = fs::canonicalize(&home).expect("canonical home");
        let first = fs::canonicalize(&first).expect("canonical first");
        let second = fs::canonicalize(&second).expect("canonical second");

        write_data_root_marker(&first, &home).expect("write data marker");
        assert!(verify_data_root_paths(&first, &first, &home).is_ok());
        fs::copy(first.join(DATA_ROOT_MARKER), second.join(DATA_ROOT_MARKER))
            .expect("copy data marker");
        assert!(verify_data_root_paths(&second, &second, &home).is_err());
        fs::remove_dir_all(root).expect("remove test root");
    }

    #[test]
    fn marker_for_another_user_cannot_authorize_deletion() {
        let root = test_root();
        let first_home = root.join("first-home");
        let second_home = root.join("second-home");
        let data = first_home.join(".qaqh");
        fs::create_dir_all(&data).expect("create data root");
        fs::create_dir_all(&second_home).expect("create second home");
        let first_home = fs::canonicalize(&first_home).expect("canonical first home");
        let second_home = fs::canonicalize(&second_home).expect("canonical second home");
        let data = fs::canonicalize(&data).expect("canonical data");

        write_data_root_marker(&data, &first_home).expect("write data marker");
        assert!(verify_data_root_paths(&data, &data, &second_home).is_err());
        fs::remove_dir_all(root).expect("remove test root");
    }

    #[test]
    fn strip_trailing_separators_preserves_roots_and_trims_dirs() {
        assert_eq!(strip_trailing_separators(Path::new("/")), PathBuf::from("/"));
        assert_eq!(
            strip_trailing_separators(Path::new("/tmp/link///")),
            PathBuf::from("/tmp/link")
        );
        #[cfg(windows)]
        {
            assert_eq!(
                strip_trailing_separators(Path::new(r"C:\")),
                PathBuf::from(r"C:\")
            );
            assert_eq!(
                strip_trailing_separators(Path::new(r"C:\work\link\\\")),
                PathBuf::from(r"C:\work\link")
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn reject_link_or_reparse_blocks_junction_with_trailing_slash_windows() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real");
        let link = dir.path().join("link");
        fs::create_dir_all(&target).unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("mklink /J");
        assert!(status.success(), "mklink /J failed: {status}");

        let with_slash = PathBuf::from(format!("{}\\", link.display()));
        assert!(
            reject_link_or_reparse(&with_slash).is_err(),
            "junction with trailing slash must be rejected"
        );
    }

    fn test_root() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "qaqh-data-root-test-{}-{nonce}",
            std::process::id()
        ))
    }
}
