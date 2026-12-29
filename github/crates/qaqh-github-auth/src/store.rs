use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::credential::{OAuthToken, StoredCredentials, WebSession};
use crate::error::AuthError;

pub trait CredentialStore: Send + Sync {
    fn load(&self) -> Result<StoredCredentials, AuthError>;
    fn save(&self, creds: &StoredCredentials) -> Result<(), AuthError>;
    fn clear(&self) -> Result<(), AuthError>;

    fn save_oauth(&self, token: OAuthToken) -> Result<(), AuthError> {
        let mut creds = self.load()?;
        creds.oauth = Some(token);
        self.save(&creds)
    }

    fn save_web_session(&self, session: WebSession) -> Result<(), AuthError> {
        let mut creds = self.load()?;
        creds.web = Some(session);
        self.save(&creds)
    }

    fn clear_oauth(&self) -> Result<(), AuthError> {
        let mut creds = self.load()?;
        creds.oauth = None;
        self.save(&creds)
    }

    fn clear_web_session(&self) -> Result<(), AuthError> {
        let mut creds = self.load()?;
        creds.web = None;
        self.save(&creds)
    }
}

#[derive(Default)]
pub struct MemoryCredentialStore {
    inner: Mutex<StoredCredentials>,
}

impl MemoryCredentialStore {
    pub fn new(initial: StoredCredentials) -> Self {
        Self {
            inner: Mutex::new(initial),
        }
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn load(&self) -> Result<StoredCredentials, AuthError> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(guard.clone())
    }

    fn save(&self, creds: &StoredCredentials) -> Result<(), AuthError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = creds.clone();
        Ok(())
    }

    fn clear(&self) -> Result<(), AuthError> {
        self.save(&StoredCredentials::default())
    }
}

/// Resolves QAQHarness's canonical data root (`$QAQH_DATA_DIR`, or `~/.qaqh` on all platforms).
pub fn default_qaqh_data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("QAQH_DATA_DIR")
        && !dir.trim().is_empty()
    {
        return PathBuf::from(dir);
    }
    let home = if cfg!(target_os = "windows") {
        std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .map(PathBuf::from)
            .unwrap_or_default()
    } else {
        std::env::var("HOME").map(PathBuf::from).unwrap_or_default()
    };
    home.join(".qaqh")
}

/// Canonical single-root path for encrypted GitHub credentials: `~/.qaqh/github/credentials.enc`.
pub fn default_credentials_path() -> PathBuf {
    default_qaqh_data_dir()
        .join("github")
        .join("credentials.enc")
}

/// DPAPI-encrypted (Windows) / mode-0600 (Unix) atomic credential store with exclusive lock file.
#[derive(Debug, Clone)]
pub struct FileCredentialStore {
    path: PathBuf,
}

impl FileCredentialStore {
    pub fn default_location() -> Self {
        Self::new(default_credentials_path())
    }

    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock_path(&self) -> PathBuf {
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "github-credentials.enc".to_owned());
        self.path.with_file_name(format!("{name}.lock"))
    }

    fn lock_exclusive(&self) -> Result<File, AuthError> {
        let lock_path = self.lock_path();
        if let Some(parent) = lock_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|e| AuthError::StoreIo(format!("create_dir_all: {e}")))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| AuthError::StoreIo(format!("open lock: {e}")))?;
        restrict_permissions(&lock_path);
        file.lock()
            .map_err(|e| AuthError::StoreIo(format!("lock file: {e}")))?;
        Ok(file)
    }
}

impl CredentialStore for FileCredentialStore {
    fn load(&self) -> Result<StoredCredentials, AuthError> {
        let _guard = self.lock_exclusive()?;
        if !self.path.exists() {
            return Ok(StoredCredentials::default());
        }
        let raw = std::fs::read_to_string(&self.path)
            .map_err(|e| AuthError::StoreIo(format!("read store: {e}")))?;
        if raw.trim().is_empty() {
            return Ok(StoredCredentials::default());
        }
        let plaintext = decrypt(raw.trim())?;
        serde_json::from_slice(&plaintext)
            .map_err(|e| AuthError::InvalidPayload(format!("decode credentials: {e}")))
    }

    fn save(&self, creds: &StoredCredentials) -> Result<(), AuthError> {
        let _guard = self.lock_exclusive()?;
        let json = serde_json::to_vec(creds)
            .map_err(|e| AuthError::InvalidPayload(format!("encode credentials: {e}")))?;
        let sealed = encrypt(&json)?;
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)
            .map_err(|e| AuthError::StoreIo(format!("create_dir_all: {e}")))?;

        let mut tmp = tempfile::NamedTempFile::new_in(parent)
            .map_err(|e| AuthError::StoreIo(format!("create temp: {e}")))?;
        restrict_permissions(tmp.path());
        tmp.write_all(sealed.as_bytes())
            .and_then(|_| tmp.flush())
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|e| AuthError::StoreIo(format!("write temp: {e}")))?;

        tmp.persist(&self.path)
            .map_err(|e| AuthError::StoreIo(format!("persist store: {}", e.error)))?;
        restrict_permissions(&self.path);
        Ok(())
    }

    fn clear(&self) -> Result<(), AuthError> {
        let _guard = self.lock_exclusive()?;
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(AuthError::StoreIo(format!("remove store: {err}"))),
        }
    }
}

#[cfg(windows)]
fn encrypt(plain: &[u8]) -> Result<String, AuthError> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let len = u32::try_from(plain.len())
        .map_err(|_| AuthError::Crypto("payload exceeds u32::MAX".into()))?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    // SAFETY: `in_blob` borrows `plain` for the synchronous Win32 DPAPI call; `out_blob.pbData`
    // is allocated by `CryptProtectData` on success and freed via `LocalFree` before returning.
    unsafe {
        let ok = CryptProtectData(
            &in_blob,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        );
        if ok == 0 {
            return Err(AuthError::Crypto(format!(
                "CryptProtectData failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        let bytes = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(out_blob.pbData.cast());
        Ok(format!("dpapi:{}", STANDARD.encode(bytes)))
    }
}

#[cfg(windows)]
fn decrypt(raw: &str) -> Result<Vec<u8>, AuthError> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};

    let b64 = raw
        .strip_prefix("dpapi:")
        .ok_or_else(|| AuthError::Crypto("credential blob missing `dpapi:` prefix".into()))?;
    let cipher = STANDARD
        .decode(b64)
        .map_err(|e| AuthError::Crypto(format!("invalid base64: {e}")))?;
    let len = u32::try_from(cipher.len())
        .map_err(|_| AuthError::Crypto("ciphertext exceeds u32::MAX".into()))?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    // SAFETY: `in_blob` borrows `cipher` for the synchronous Win32 DPAPI call; `out_blob.pbData`
    // is allocated by `CryptUnprotectData` on success and freed via `LocalFree` before returning.
    unsafe {
        let ok = CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            0,
            &mut out_blob,
        );
        if ok == 0 {
            return Err(AuthError::Crypto(format!(
                "CryptUnprotectData failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        let bytes = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(out_blob.pbData.cast());
        Ok(bytes)
    }
}

#[cfg(not(windows))]
fn encrypt(plain: &[u8]) -> Result<String, AuthError> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    Ok(format!("unix0600:{}", STANDARD.encode(plain)))
}

#[cfg(not(windows))]
fn decrypt(raw: &str) -> Result<Vec<u8>, AuthError> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let b64 = raw
        .strip_prefix("unix0600:")
        .ok_or_else(|| AuthError::Crypto("credential blob missing `unix0600:` prefix".into()))?;
    STANDARD
        .decode(b64)
        .map_err(|e| AuthError::Crypto(format!("invalid base64: {e}")))
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credential::WebCookie;

    #[test]
    fn file_store_roundtrips_encrypted_credentials_and_clears_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("github-creds.enc");
        let store = FileCredentialStore::new(path.clone());

        assert_eq!(store.load().expect("empty load"), StoredCredentials::default());

        let token = OAuthToken::new(
            "gho_dpapi_secret_token".into(),
            "bearer".into(),
            vec!["repo".into(), "workflow".into()],
            1_700_000_000,
            Some("QAQTam".into()),
        )
        .expect("token");
        let session = WebSession::from_cookies(
            vec![WebCookie {
                name: "user_session".into(),
                value: "cookie_secret_987".into(),
                domain: "github.com".into(),
                http_only: true,
                expires_unix: None,
            }],
            None,
            1_700_000_000,
        )
        .expect("session");

        store.save_oauth(token.clone()).expect("save oauth");
        store.save_web_session(session.clone()).expect("save web");

        let raw_on_disk = std::fs::read_to_string(&path).expect("read raw");
        assert!(
            !raw_on_disk.contains("gho_dpapi_secret_token"),
            "plaintext token must never be stored on disk"
        );
        assert!(
            !raw_on_disk.contains("cookie_secret_987"),
            "plaintext cookie must never be stored on disk"
        );
        #[cfg(windows)]
        assert!(raw_on_disk.starts_with("dpapi:"));

        let loaded = store.load().expect("reload");
        assert_eq!(loaded.oauth, Some(token));
        assert_eq!(loaded.web, Some(session));

        store.clear_oauth().expect("clear oauth");
        let after_oauth_clear = store.load().expect("reload after oauth clear");
        assert!(after_oauth_clear.oauth.is_none());
        assert!(after_oauth_clear.web.is_some());

        store.clear().expect("clear all");
        assert!(!path.exists());
    }

    #[test]
    fn rejects_corrupted_blob_fail_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("bad.enc");
        std::fs::write(&path, "not-a-valid-prefix:1234").expect("write");
        let store = FileCredentialStore::new(path);
        assert!(matches!(store.load(), Err(AuthError::Crypto(_))));
    }

    #[test]
    fn default_credentials_path_lives_inside_qaqh_root() {
        let path = default_credentials_path();
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("credentials.enc")
        );
        assert_eq!(
            path.parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str()),
            Some("github")
        );
    }
}
