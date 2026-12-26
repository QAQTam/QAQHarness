
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretSlot {
    Main,
}

impl SecretSlot {
    fn key(self) -> &'static str {
        match self {
            SecretSlot::Main => "main",
        }
    }
}

fn validate_mcp_secret_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err(format!("[secrets.mcp] 名长度必须 1..=64（得到 {name:?}）"));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err(format!(
            "[secrets.mcp] 名 {name:?} 含非法字符：仅允许小写字母、数字、'_'、'-'"
        ));
    }
    Ok(())
}

fn validate_profile_secret_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err(format!("profile 名长度必须 1..=64（得到 {name:?}）"));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err(format!(
            "profile 名 {name:?} 不能自带密钥：仅允许小写字母、数字、'_'、'-'"
        ));
    }
    Ok(())
}

pub const CONFIG_MARKER: &str = "set";

#[derive(Clone)]
pub struct SecretStore {
    path: PathBuf,
}

impl SecretStore {

    pub fn default_location() -> Self {
        Self::new(qaqh_config_schema::platform::config_path().with_file_name("secrets.toml"))
    }

    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self, slot: SecretSlot) -> Option<String> {
        let data = std::fs::read_to_string(&self.path).ok()?;
        let doc: toml::Value = toml::from_str(&data).ok()?;
        let raw = doc
            .get(slot.key())
            .and_then(|s| s.get("api_key"))
            .and_then(|k| k.as_str())?;
        decrypt(raw).ok()
    }

    pub fn has(&self, slot: SecretSlot) -> bool {
        let Ok(data) = std::fs::read_to_string(&self.path) else {
            return false;
        };
        let Ok(doc) = toml::from_str::<toml::Value>(&data) else {
            return false;
        };
        doc.get(slot.key())
            .and_then(|s| s.get("api_key"))
            .and_then(|k| k.as_str())
            .is_some_and(|raw| !raw.is_empty())
    }

    pub fn set(&self, slot: SecretSlot, plaintext: &str) -> Result<(), String> {
        let encoded = encrypt(plaintext.as_bytes())?;
        self.transaction(|doc| {
            let mut table = match doc.get(slot.key()).cloned() {
                Some(toml::Value::Table(t)) => t,
                _ => toml::map::Map::new(),
            };
            table.insert("api_key".to_owned(), toml::Value::String(encoded));
            doc.insert(slot.key().to_owned(), toml::Value::Table(table));
            Ok(true)
        })
        .map(|_| ())
    }

    pub fn delete(&self, slot: SecretSlot) -> Result<(), String> {

        self.transaction(|doc| {
            if doc.remove(slot.key()).is_some() {
                return Ok(true);
            }
            Ok(false)
        })
        .map(|_| ())
    }

    pub fn load_mcp(&self, name: &str) -> Option<String> {
        if validate_mcp_secret_name(name).is_err() {
            return None;
        }
        let data = std::fs::read_to_string(&self.path).ok()?;
        let doc: toml::Value = toml::from_str(&data).ok()?;
        let raw = doc
            .get("secrets")
            .and_then(|s| s.get("mcp"))
            .and_then(|m| m.get(name))
            .and_then(|v| v.as_str())?;
        decrypt(raw).ok()
    }

    pub fn has_mcp(&self, name: &str) -> bool {
        if validate_mcp_secret_name(name).is_err() {
            return false;
        }
        let Ok(data) = std::fs::read_to_string(&self.path) else {
            return false;
        };
        let Ok(doc) = toml::from_str::<toml::Value>(&data) else {
            return false;
        };
        doc.get("secrets")
            .and_then(|s| s.get("mcp"))
            .and_then(|m| m.get(name))
            .and_then(|v| v.as_str())
            .is_some_and(|raw| !raw.is_empty())
    }

    pub fn list_mcp(&self) -> Vec<String> {
        let Ok(data) = std::fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        let Ok(doc) = toml::from_str::<toml::Value>(&data) else {
            return Vec::new();
        };
        let mut names: Vec<String> = doc
            .get("secrets")
            .and_then(|s| s.get("mcp"))
            .and_then(|m| m.as_table())
            .map(|table| {
                table
                    .iter()
                    .filter(|(_, v)| v.as_str().is_some_and(|raw| !raw.is_empty()))
                    .map(|(k, _)| k.to_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    pub fn set_mcp(&self, name: &str, plaintext: &str) -> Result<(), String> {
        validate_mcp_secret_name(name)?;
        let encoded = encrypt(plaintext.as_bytes())?;
        self.transaction(|doc| {
            let mut secrets = match doc.get("secrets").cloned() {
                Some(toml::Value::Table(t)) => t,
                _ => toml::map::Map::new(),
            };
            let mut mcp = match secrets.get("mcp").cloned() {
                Some(toml::Value::Table(t)) => t,
                _ => toml::map::Map::new(),
            };
            mcp.insert(name.to_owned(), toml::Value::String(encoded));
            secrets.insert("mcp".to_owned(), toml::Value::Table(mcp));
            doc.insert("secrets".to_owned(), toml::Value::Table(secrets));
            Ok(true)
        })
        .map(|_| ())
    }

    pub fn delete_mcp(&self, name: &str) -> Result<(), String> {
        validate_mcp_secret_name(name)?;
        let first = self.transaction(|doc| {
            let Some(toml::Value::Table(mut secrets)) = doc.get("secrets").cloned() else {
                return Ok(false);
            };
            let Some(toml::Value::Table(mut mcp)) = secrets.get("mcp").cloned() else {
                return Ok(false);
            };
            mcp.remove(name);
            secrets.insert("mcp".to_owned(), toml::Value::Table(mcp));
            doc.insert("secrets".to_owned(), toml::Value::Table(secrets));
            Ok(true)
        })?;
        if first {
            return Ok(());
        }

        self.transaction(|doc| {
            let Some(toml::Value::Table(mut secrets)) = doc.get("secrets").cloned() else {
                return Ok(false);
            };
            let Some(toml::Value::Table(mut mcp)) = secrets.get("mcp").cloned() else {
                return Ok(false);
            };
            if mcp.remove(name).is_some() {
                secrets.insert("mcp".to_owned(), toml::Value::Table(mcp));
                doc.insert("secrets".to_owned(), toml::Value::Table(secrets));
                return Ok(true);
            }
            Ok(false)
        })
        .map(|_| ())
    }

    pub fn load_provider_key(&self, provider_id: &str) -> Option<String> {
        validate_profile_secret_name(provider_id).ok()?;
        self.load_named_slot("providers", provider_id)
    }

    pub fn has_provider_key(&self, provider_id: &str) -> bool {
        if validate_profile_secret_name(provider_id).is_err() {
            return false;
        }
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|data| toml::from_str::<toml::Value>(&data).ok())
            .and_then(|doc| {
                doc.get("secrets")?
                    .get("providers")?
                    .get(provider_id)?
                    .as_str()
                    .map(|raw| !raw.is_empty())
            })
            .unwrap_or(false)
    }

    pub fn set_provider_key(&self, provider_id: &str, plaintext: &str) -> Result<(), String> {
        validate_profile_secret_name(provider_id)?;
        self.set_named_slot("providers", provider_id, plaintext)
    }

    pub fn delete_provider_key(&self, provider_id: &str) -> Result<(), String> {
        validate_profile_secret_name(provider_id)?;
        self.delete_named_slot("providers", provider_id)
    }

    fn load_named_slot(&self, section: &str, name: &str) -> Option<String> {
        let data = std::fs::read_to_string(&self.path).ok()?;
        let doc: toml::Value = toml::from_str(&data).ok()?;
        let raw = doc.get("secrets")?.get(section)?.get(name)?.as_str()?;
        decrypt(raw).ok()
    }

    fn set_named_slot(&self, section: &str, name: &str, plaintext: &str) -> Result<(), String> {
        let encoded = encrypt(plaintext.as_bytes())?;
        self.transaction(|doc| {
            let mut secrets = match doc.get("secrets").cloned() {
                Some(toml::Value::Table(t)) => t,
                _ => toml::map::Map::new(),
            };
            let mut map = match secrets.get(section).cloned() {
                Some(toml::Value::Table(t)) => t,
                _ => toml::map::Map::new(),
            };
            map.insert(name.to_owned(), toml::Value::String(encoded));
            secrets.insert(section.to_owned(), toml::Value::Table(map));
            doc.insert("secrets".to_owned(), toml::Value::Table(secrets));
            Ok(true)
        })
        .map(|_| ())
    }

    fn delete_named_slot(&self, section: &str, name: &str) -> Result<(), String> {
        let first = self.transaction(|doc| {
            let Some(toml::Value::Table(mut secrets)) = doc.get("secrets").cloned() else {
                return Ok(false);
            };
            let Some(toml::Value::Table(mut map)) = secrets.get(section).cloned() else {
                return Ok(false);
            };
            map.remove(name);
            secrets.insert(section.to_owned(), toml::Value::Table(map));
            doc.insert("secrets".to_owned(), toml::Value::Table(secrets));
            Ok(true)
        })?;
        if first {
            return Ok(());
        }

        self.transaction(|doc| {
            let Some(toml::Value::Table(mut secrets)) = doc.get("secrets").cloned() else {
                return Ok(false);
            };
            let Some(toml::Value::Table(mut map)) = secrets.get(section).cloned() else {
                return Ok(false);
            };
            if map.remove(name).is_some() {
                secrets.insert(section.to_owned(), toml::Value::Table(map));
                doc.insert("secrets".to_owned(), toml::Value::Table(secrets));
                return Ok(true);
            }
            Ok(false)
        })
        .map(|_| ())
    }

    fn read_doc(&self) -> toml::map::Map<String, toml::Value> {
        let Ok(data) = std::fs::read_to_string(&self.path) else {
            return toml::map::Map::new();
        };
        toml::from_str(&data).unwrap_or_default()
    }

    fn transaction<F>(&self, mutate: F) -> Result<bool, String>
    where
        F: FnOnce(&mut toml::map::Map<String, toml::Value>) -> Result<bool, String>,
    {
        let _guard = self.lock_exclusive()?;
        let mut doc = self.read_doc();
        if !mutate(&mut doc)? {
            return Ok(false);
        }
        self.write_doc(&doc)?;
        Ok(true)
    }

    fn lock_exclusive(&self) -> Result<File, String> {
        let lock_path = self.lock_path();
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("secrets create_dir_all failed: {e}"))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("secrets open lock {:?} failed: {e}", lock_path))?;

        restrict_permissions(&lock_path);
        file.lock()
            .map_err(|e| format!("secrets lock {:?} failed: {e}", lock_path))?;
        Ok(file)
    }

    fn lock_path(&self) -> PathBuf {
        sibling_path(&self.path, "secrets.toml", ".lock")
    }

    fn write_doc(&self, doc: &toml::map::Map<String, toml::Value>) -> Result<(), String> {
        let content = toml::to_string_pretty(doc)
            .map_err(|e| format!("secrets serialization failed: {e}"))?;
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("secrets create_dir_all failed: {e}"))?;

        let mut temp = tempfile::NamedTempFile::new_in(parent)
            .map_err(|e| format!("secrets write failed: {e}"))?;
        let result = (|| -> std::io::Result<()> {
            restrict_permissions(temp.path());
            temp.write_all(content.as_bytes())?;
            temp.flush()?;

            temp.as_file().sync_all()?;
            Ok(())
        })();
        if let Err(e) = result {
            return Err(format!("secrets write failed: {e}"));
        }

        temp.persist(self.path.clone())
            .map_err(|e| format!("secrets rename failed: {}", e.error))?;
        restrict_permissions(&self.path);
        Ok(())
    }
}

fn sibling_path(path: &Path, fallback: &str, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| fallback.to_owned());
    path.with_file_name(format!("{name}{suffix}"))
}

pub fn protect(plain: &[u8]) -> Result<String, String> {
    encrypt(plain)
}

pub fn unprotect(cipher: &str) -> Result<Vec<u8>, String> {
    decrypt(cipher).map(String::into_bytes)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn encrypt(plain: &[u8]) -> Result<String, String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(plain.len()).map_err(|_| "secret exceeds u32::MAX bytes".to_string())?,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    // SAFETY: `in_blob` points to `plain` for the duration of the call; `out_blob` is
    // allocated by DPAPI on success and released immediately via `LocalFree`.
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
            return Err(format!(
                "CryptProtectData failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let bytes = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(out_blob.pbData as *mut core::ffi::c_void);
        Ok(format!("dpapi:{}", STANDARD.encode(&bytes)))
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn decrypt(raw: &str) -> Result<String, String> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};

    let b64 = raw
        .strip_prefix("dpapi:")
        .ok_or_else(|| "secret is not a dpapi blob".to_string())?;
    let blob = STANDARD
        .decode(b64)
        .map_err(|e| format!("secret base64 解码失败: {e}"))?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(blob.len()).map_err(|_| "secret exceeds u32::MAX bytes".to_string())?,
        pbData: blob.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    // SAFETY: `in_blob` points to `blob` for the duration of the call; `out_blob` is
    // allocated by DPAPI on success and released immediately via `LocalFree`.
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
            return Err(format!(
                "CryptUnprotectData failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let bytes = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(out_blob.pbData as *mut core::ffi::c_void);
        String::from_utf8(bytes).map_err(|_| "decrypted secret is not utf-8".to_string())
    }
}

#[cfg(not(windows))]
fn encrypt(plain: &[u8]) -> Result<String, String> {

    String::from_utf8(plain.to_vec()).map_err(|_| "secret is not utf-8".to_string())
}

#[cfg(not(windows))]
fn decrypt(raw: &str) -> Result<String, String> {
    Ok(raw.to_string())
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

    use base64::{Engine as _, engine::general_purpose::STANDARD};

    #[test]
    fn base64_roundtrip() {
        for sample in [
            b"".as_slice(),
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            b"sk-1234567890-abcdefghijklmnopqrstuvwxyz",
        ] {
            let encoded = STANDARD.encode(sample);
            assert_eq!(
                STANDARD.decode(&encoded).unwrap(),
                sample,
                "sample: {sample:?}"
            );
        }
        assert_eq!(STANDARD.encode(b"foo"), "Zm9v");
        assert_eq!(STANDARD.encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let secret = "sk-test-secret-value";
        let encoded = encrypt(secret.as_bytes()).expect("encrypt");
        #[cfg(windows)]
        assert!(
            encoded.starts_with("dpapi:"),
            "windows secrets are dpapi blobs"
        );
        assert_eq!(decrypt(&encoded).expect("decrypt"), secret);
    }

    #[test]
    fn store_roundtrip_delete() {
        let dir = std::env::temp_dir().join(format!("qaqh-secrets-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("secrets.toml");
        let store = SecretStore::new(path.clone());

        assert!(!store.has(SecretSlot::Main));
        assert!(store.load(SecretSlot::Main).is_none());

        store.set(SecretSlot::Main, "sk-main").expect("set main");
        assert!(store.has(SecretSlot::Main));
        assert_eq!(store.load(SecretSlot::Main).as_deref(), Some("sk-main"));

        store
            .set(SecretSlot::Main, "sk-main-2")
            .expect("re-set main");
        assert_eq!(store.load(SecretSlot::Main).as_deref(), Some("sk-main-2"));

        store.delete(SecretSlot::Main).expect("delete main");
        assert!(!store.has(SecretSlot::Main));
        assert!(store.load(SecretSlot::Main).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marker_value_is_opaque() {
        assert_eq!(CONFIG_MARKER, "set");
    }
}
