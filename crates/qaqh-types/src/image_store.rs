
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
    let dir = images_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("image store mkdir: {e}"))?;
    let path = dir.join(format!("{sha}.{}", ext_for_mime(mime_type)));
    if !path.exists() {

        let mut temp = tempfile::NamedTempFile::new_in(&dir)
            .map_err(|e| format!("image store write: {e}"))?;
        std::io::Write::write_all(&mut temp, b64.as_bytes())
            .map_err(|e| format!("image store write: {e}"))?;
        std::io::Write::flush(&mut temp).map_err(|e| format!("image store write: {e}"))?;
        temp.as_file()
            .sync_all()
            .map_err(|e| format!("image store sync: {e}"))?;
        temp.persist(path.clone())
            .map(|_| ())
            .map_err(|e| format!("image store rename: {}", e.error))?;
    }
    Ok(sha)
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

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(data))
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

    #[test]
    fn image_ref_block_serializes_with_tagged_shape() {
        let block = crate::message::ContentBlock::image_ref("abc123", "image/png", 42);
        let json = serde_json::to_value(&block).expect("serialize");
        assert_eq!(json["type"], "image_ref");
        assert_eq!(json["sha256"], "abc123");
        assert_eq!(json["mime_type"], "image/png");
        assert_eq!(json["bytes_len"], 42);
        let back: crate::message::ContentBlock = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, block);
    }
}
