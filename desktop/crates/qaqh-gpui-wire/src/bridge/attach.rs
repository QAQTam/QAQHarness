//! 附件与引用内容：一切字节都走内容寻址 blob（`upload_blob` / `fetch_blob`），
//! 桥只负责"落盘/内存读取 → 判 MIME → 上传"，不解释业务语义。

use std::path::Path;
use std::sync::Arc;

use super::*;
use qaqh_protocol::{ContentRef, SessionId};

/// 附件上限（与图片口径一致）。
pub const MAX_ATTACHMENT_BYTES: usize = 4 * 1024 * 1024;

pub fn detect_attachment_mime(bytes: &[u8]) -> Result<&'static str, String> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Ok("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Ok("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Ok("image/webp")
    } else if std::str::from_utf8(bytes).is_ok() && !bytes.contains(&0) {
        Ok("text/plain; charset=utf-8")
    } else {
        Err("支持 PNG、JPEG、GIF、WebP 图片和 UTF-8 文本附件".into())
    }
}

/// 校验内存附件字节（非空、<= 4 MiB、支持的图片或 UTF-8 文本），返回 MIME 类型。
pub fn validate_attachment_bytes(bytes: &[u8]) -> Result<String, String> {
    if bytes.is_empty() {
        return Err("附件内容为空".into());
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err("附件最大 4 MiB".into());
    }
    Ok(detect_attachment_mime(bytes)?.to_string())
}

/// 从本地文件读取并校验附件字节（上限 4 MiB + MIME 校验）。
pub fn read_attachment_file(path: &Path) -> Result<(Vec<u8>, String, Option<String>), String> {
    use std::io::Read;
    let display_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(ToOwned::to_owned);
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|error| error.to_string())?
        .take(MAX_ATTACHMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let mime = validate_attachment_bytes(&bytes)?;
    Ok((bytes, mime, display_name))
}

/// 附件读取 → `upload_blob`（图片与文本同一路，零 base64 膨胀）。
pub(super) async fn prepare_attachment(
    client: &V3Client<YamuxTransport>,
    session_id: &SessionId,
    path: PathBuf,
) -> Result<(PreparedAttachment, Vec<u8>), String> {
    let (bytes, mime, display_name) =
        tokio::task::spawn_blocking(move || read_attachment_file(&path))
            .await
            .map_err(|error| error.to_string())??;
    let hash = client
        .upload_blob(session_id, &bytes)
        .await
        .map_err(|error| error.to_string())?;
    let prepared = PreparedAttachment {
        hash,
        len: bytes.len() as u64,
        mime,
        display_name,
    };
    Ok((prepared, bytes))
}

/// 内存字节校验 → `upload_blob`（剪贴板截图与本地暂存附件免落临时文件）。
pub(super) async fn prepare_attachment_bytes(
    client: &V3Client<YamuxTransport>,
    session_id: &SessionId,
    bytes: Arc<[u8]>,
    display_name: Option<String>,
) -> Result<(PreparedAttachment, Arc<[u8]>), String> {
    let mime = validate_attachment_bytes(&bytes)?;
    let hash = client
        .upload_blob(session_id, &bytes)
        .await
        .map_err(|error| error.to_string())?;
    let prepared = PreparedAttachment {
        hash,
        len: bytes.len() as u64,
        mime,
        display_name,
    };
    Ok((prepared, bytes))
}

/// 内容引用取全文（`Inline` 直接用，`Blob` 拉回后按 UTF-8 解）。
pub(super) async fn review_text(
    client: &V3Client<YamuxTransport>,
    reference: &ContentRef,
) -> Result<String, String> {
    match reference {
        ContentRef::Inline { text } => Ok(text.clone()),
        ContentRef::Windowed { preview, .. } => Ok(preview.clone()),
        ContentRef::Blob { hash, .. } => {
            let bytes = client
                .fetch_blob(hash)
                .await
                .map_err(|error| error.to_string())?;
            String::from_utf8(bytes.to_vec()).map_err(|error| error.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::detect_attachment_mime;

    #[test]
    fn detects_supported_images_utf8_and_rejects_binary() {
        assert_eq!(
            detect_attachment_mime(b"\x89PNG\r\n\x1a\npayload").unwrap(),
            "image/png"
        );
        assert_eq!(
            detect_attachment_mime(&[0xff, 0xd8, 0xff, 0xe0]).unwrap(),
            "image/jpeg"
        );
        assert_eq!(detect_attachment_mime(b"GIF89a123").unwrap(), "image/gif");
        assert_eq!(
            detect_attachment_mime(b"RIFF\x00\x00\x00\x00WEBP").unwrap(),
            "image/webp"
        );
        assert_eq!(
            detect_attachment_mime("你好 world".as_bytes()).unwrap(),
            "text/plain; charset=utf-8"
        );
        assert!(detect_attachment_mime(b"abc\x00def").is_err());
        assert!(detect_attachment_mime(&[0xff, 0xfe, 0xfd]).is_err());
    }
}
