
use std::fs;
use std::path::PathBuf;

use crate::platform::data_dir;

pub fn images_dir() -> PathBuf {
    data_dir().join("images")
}

pub fn store_image_b64(b64: &str, mime_type: &str) -> Result<String, String> {
    if b64.is_empty() {
        return Err("image payload is empty".to_string());
    }
    let sha = sha256_hex(b64.as_bytes());
    store_image_b64_as(&sha, b64, mime_type)?;
    Ok(sha)
}

/// 把 base64 载荷写到调用方指定的内容哈希下。
///
/// 已上传 blob 的时间线引用必须保持原始字节哈希；模型侧仍从该键读出 base64。
pub fn store_image_b64_as(sha256: &str, b64: &str, mime_type: &str) -> Result<(), String> {
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("image store key must be 64 hex chars".to_string());
    }
    if b64.is_empty() {
        return Err("image payload is empty".to_string());
    }
    let dir = images_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("image store mkdir: {e}"))?;
    let path = dir.join(format!("{sha256}.{}", ext_for_mime(mime_type)));
    if path.exists() {
        return Ok(());
    }
    let mut temp = tempfile::NamedTempFile::new_in(&dir)
        .map_err(|e| format!("image store write: {e}"))?;
    std::io::Write::write_all(&mut temp, b64.as_bytes())
        .map_err(|e| format!("image store write: {e}"))?;
    std::io::Write::flush(&mut temp).map_err(|e| format!("image store write: {e}"))?;
    temp.as_file()
        .sync_all()
        .map_err(|e| format!("image store sync: {e}"))?;
    temp.persist(path)
        .map(|_| ())
        .map_err(|e| format!("image store rename: {}", e.error))
}

pub fn load_image_b64(sha256: &str, mime_type: &str) -> Result<String, String> {
    let path = images_dir().join(format!("{sha256}.{}", ext_for_mime(mime_type)));
    fs::read_to_string(&path).map_err(|e| format!("image {sha256} not loadable: {e}"))
}

pub fn ext_for_mime(mime_type: &str) -> &'static str {
    match mime_type {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",

        _ => "png",
    }
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(data).into()
}

pub fn sha256_parts(parts: &[&[u8]]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256_bytes(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_and_load_round_trip_is_idempotent() {
        let dir = images_dir();
        let _ = fs::remove_dir_all(&dir);
        let b64 = "aGVsbG8gcXNxag==";
        let sha = store_image_b64(b64, "image/png").expect("store");
        assert_eq!(sha.len(), 64);

        let sha2 = store_image_b64(b64, "image/png").expect("re-store");
        assert_eq!(sha, sha2);
        assert_eq!(load_image_b64(&sha, "image/png").expect("load"), b64);
        let files: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        assert_eq!(files.len(), 1, "content addressing must dedup");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_missing_image_is_actionable_error() {
        let err = load_image_b64("deadbeef", "image/png").unwrap_err();
        assert!(err.contains("deadbeef"));
    }

    #[test]
    fn ext_for_mime_covers_common_types() {
        assert_eq!(ext_for_mime("image/jpeg"), "jpg");
        assert_eq!(ext_for_mime("image/webp"), "webp");
        assert_eq!(ext_for_mime("image/unknown"), "png");
    }

}
