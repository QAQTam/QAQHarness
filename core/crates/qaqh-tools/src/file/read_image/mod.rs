
pub mod image_utils;

use std::collections::HashMap;
use std::path::PathBuf;
#[cfg(test)]
use std::time::Duration;
use std::sync::Mutex;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::file::file_mutate::{mutation_error, resolve_mutation_path};
use crate::file::tool_api::{ToolCallContext, ToolExecutionError};

const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

static IMAGE_REGISTRY: std::sync::LazyLock<Mutex<HashMap<String, Vec<ImageEntry>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone)]
struct ImageEntry {
    mime_type: String,

    sha256: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImageRegistryMemoryStats {
    pub session_count: usize,
    pub entry_count: usize,
    pub heap_estimate_bytes: u64,
}

pub fn memory_stats() -> ImageRegistryMemoryStats {
    let Ok(registry) = IMAGE_REGISTRY.lock() else {
        return ImageRegistryMemoryStats::default();
    };
    let mut stats = ImageRegistryMemoryStats {
        session_count: registry.len(),
        heap_estimate_bytes: registry
            .capacity()
            .saturating_mul(std::mem::size_of::<(String, Vec<ImageEntry>)>())
            as u64,
        ..ImageRegistryMemoryStats::default()
    };
    for (session_id, entries) in registry.iter() {
        stats.entry_count = stats.entry_count.saturating_add(entries.len());
        stats.heap_estimate_bytes = stats
            .heap_estimate_bytes
            .saturating_add(session_id.capacity() as u64)
            .saturating_add(
                entries
                    .capacity()
                    .saturating_mul(std::mem::size_of::<ImageEntry>()) as u64,
            );
        for entry in entries {
            stats.heap_estimate_bytes = stats
                .heap_estimate_bytes
                .saturating_add(entry.mime_type.capacity() as u64)
                .saturating_add(entry.sha256.capacity() as u64);
        }
    }
    stats
}

pub fn store_image(session_id: &str, mime_type: &str, data: &str) -> Result<(), String> {
    let sha256 = qaqh_config_schema::image_store::store_image_b64(data, mime_type)
        .map_err(|error| format!("image persist failed: {error}"))?;
    let mut reg = IMAGE_REGISTRY
        .lock()
        .map_err(|_| "image registry poisoned".to_string())?;
    reg.entry(session_id.to_string())
        .or_default()
        .push(ImageEntry {
            mime_type: mime_type.to_string(),
            sha256,
        });
    Ok(())
}

pub fn register_image_ref(session_id: &str, mime_type: &str, sha256: &str) {
    if let Ok(mut reg) = IMAGE_REGISTRY.lock() {
        reg.entry(session_id.to_string())
            .or_default()
            .push(ImageEntry {
                mime_type: mime_type.to_string(),
                sha256: sha256.to_string(),
            });
    }
}

pub fn reset_images(session_id: &str) {
    if let Ok(mut reg) = IMAGE_REGISTRY.lock() {
        reg.remove(session_id);
    }
}

pub fn peek_image(session_id: &str, index: usize) -> Option<(String, String)> {
    let entry = {
        let reg = IMAGE_REGISTRY.lock().ok()?;
        let entries = reg.get(session_id)?;
        entries.get(index)?.clone()
    };
    let data = qaqh_config_schema::image_store::load_image_b64(&entry.sha256, &entry.mime_type).ok()?;
    Some((entry.mime_type.clone(), data))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadImageArgs {
    /// Uploaded image index (0-based). Provide exactly one of image_index or path.
    #[serde(default)]
    pub image_index: Option<u64>,
    /// Image file path. Omit image_index when reading a file; never supply both.
    #[serde(default, alias = "file_path")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReadImageOutput {
    pub status: String,
    pub source: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub base64_bytes: usize,
    #[serde(skip)]
    #[schemars(skip)]
    pub(crate) image: Option<qaqh_tool_core::ToolImage>,
}

pub struct ReadImageTool;

impl ReadImageTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: ReadImageArgs,
    ) -> Result<ReadImageOutput, ToolExecutionError> {
        if args.image_index.is_some() == args.path.is_some()
            || args
                .path
                .as_deref()
                .is_some_and(|path| path.trim().is_empty())
        {
            return Err(mutation_error(
                "invalid_arguments",
                "read_image: provide exactly one of image_index or a non-empty path; omit or null the unused source. File paths do not have upload indices.",
                None,
                json!({}),
            ));
        }
        let (raw_bytes, display) = if let Some(index) = args.image_index {
            let index = index as usize;
            let session_id = &ctx.session_id;
            let (_mime, data) = peek_image(session_id, index).ok_or_else(|| {
                mutation_error(
                    "tool_error",
                    format!(
                        "read_image: image_index {index} not found in session '{session_id}'. The upload may have left the context. Ask the user to re-attach it."
                    ),
                    None,
                    json!({}),
                )
            })?;
            if data.len() > image_utils::MAX_BASE64_BYTES * 4 {
                return Err(mutation_error(
                    "tool_error",
                    format!(
                        "read_image: upload #{index} is too large ({}, limit ~{} bytes)",
                        data.len(),
                        image_utils::MAX_BASE64_BYTES * 4
                    ),
                    None,
                    json!({}),
                ));
            }
            let raw = image_utils::decode_base64(&data).map_err(|error| {
                mutation_error(
                    "tool_error",
                    format!("read_image: upload #{index} has invalid base64: {error}"),
                    None,
                    json!({}),
                )
            })?;
            (raw, format!("upload #{index}"))
        } else if let Some(path) = args.path.as_deref().filter(|path| !path.is_empty()) {
            read_image_file(ctx, path)?
        } else {
            return Err(mutation_error(
                "tool_error",
                "read_image: either image_index or path is required. If you see [Image #N: ...] in the conversation, use image_index=N.",
                None,
                json!({}),
            ));
        };

        let normalized = image_utils::normalize_image(&raw_bytes).map_err(|error| {
            mutation_error(
                "tool_error",
                format!("read_image: {display}: {error}"),
                None,
                json!({}),
            )
        })?;
        let mime_type = normalized.mime.to_string();
        let data = image_utils::encode_base64(&normalized.bytes);
        Ok(ReadImageOutput {
            status: "ok".to_string(),
            source: display,
            mime_type: mime_type.clone(),
            width: normalized.width,
            height: normalized.height,
            base64_bytes: data.len(),
            image: Some(qaqh_tool_core::ToolImage { mime_type, data }),
        })
    }

}

#[allow(clippy::result_large_err)]
fn read_image_file(
    ctx: &ToolCallContext,
    path: &str,
) -> Result<(Vec<u8>, String), ToolExecutionError> {
    let full = PathBuf::from(resolve_mutation_path(ctx, path));
    let metadata = std::fs::metadata(&full).map_err(|error| {
        mutation_error(
            "tool_error",
            format!("read_image: cannot stat '{}': {error}", full.display()),
            None,
            json!({}),
        )
    })?;
    if !metadata.is_file() {
        return Err(mutation_error(
            "tool_error",
            format!("read_image: '{}' is not a regular file", full.display()),
            None,
            json!({}),
        ));
    }
    if metadata.len() as usize > MAX_IMAGE_BYTES {
        return Err(mutation_error(
            "tool_error",
            format!(
                "read_image: '{}' is too large ({} bytes, max ~{MAX_IMAGE_BYTES})",
                full.display(),
                metadata.len()
            ),
            None,
            json!({}),
        ));
    }
    let bytes = std::fs::read(&full).map_err(|error| {
        mutation_error(
            "tool_error",
            format!("read_image: cannot read '{}': {error}", full.display()),
            None,
            json!({}),
        )
    })?;
    Ok((bytes, full.display().to_string()))
}

#[cfg(test)]
pub(super) fn handle_read_image(args: serde_json::Value) -> crate::file::support::test_wire::TestToolResult {
    let call_ctx = crate::file::file_mutate::test_tool_context("read-image-compat", Duration::from_secs(30));
    let typed: ReadImageArgs =
        serde_json::from_value(args).expect("read_image args decode");
    crate::file::support::test_wire::wire_of(
        || ReadImageTool.execute(&call_ctx, typed),
        |_| "image read".to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    static IMAGE_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn test_png_bytes() -> Vec<u8> {
        vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0E, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x62, 0x60, 0x60, 0x60, 0x00, 0x00, 0x00, 0x04, 0x00, 0x01, 0x27, 0x34, 0x03,
            0x7A, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ]
    }

    #[test]
    fn registry_peek_is_non_destructive() {
        let _serial = IMAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("qaqh-read-img-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        unsafe { std::env::set_var("QAQH_DATA_DIR", &tmp) };
        let session_id = "read_image_registry_test";
        store_image(session_id, "image/png", "Zm9v").expect("store");
        assert_eq!(
            peek_image(session_id, 0),
            Some(("image/png".into(), "Zm9v".into()))
        );

        assert_eq!(
            peek_image(session_id, 0),
            Some(("image/png".into(), "Zm9v".into()))
        );
        assert_eq!(peek_image(session_id, 1), None);
        assert_eq!(peek_image("other-seed", 0), None);

        unsafe { std::env::remove_var("QAQH_DATA_DIR") };
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn reset_then_replay_keeps_indices_stable() {

        let _serial = IMAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("qaqh-read-img-reset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        unsafe { std::env::set_var("QAQH_DATA_DIR", &tmp) };
        let session_id = "read_image_reset_test";
        store_image(session_id, "image/png", "AAA").expect("store");
        store_image(session_id, "image/jpeg", "BBB").expect("store");
        reset_images(session_id);
        reset_images(session_id);
        store_image(session_id, "image/png", "AAA").expect("store");
        store_image(session_id, "image/jpeg", "BBB").expect("store");
        assert_eq!(
            peek_image(session_id, 0),
            Some(("image/png".into(), "AAA".into()))
        );
        assert_eq!(
            peek_image(session_id, 1),
            Some(("image/jpeg".into(), "BBB".into()))
        );
        assert_eq!(peek_image(session_id, 2), None);

        unsafe { std::env::remove_var("QAQH_DATA_DIR") };
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn register_image_ref_rebuilds_peek_without_bytes() {

        let _serial = IMAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("qaqh-read-img-ref-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        unsafe { std::env::set_var("QAQH_DATA_DIR", &tmp) };

        let b64 = "aW1hZ2UtcmVmLXJlYnVpbGQ=";
        let sha = qaqh_config_schema::image_store::store_image_b64(b64, "image/jpeg").expect("store");
        let session_id = "read_image_ref_test";
        reset_images(session_id);
        register_image_ref(session_id, "image/jpeg", &sha);
        assert_eq!(
            peek_image(session_id, 0),
            Some(("image/jpeg".into(), b64.into()))
        );

        reset_images(session_id);
        register_image_ref(session_id, "image/jpeg", &sha);
        assert_eq!(
            peek_image(session_id, 0),
            Some(("image/jpeg".into(), b64.into()))
        );

        unsafe { std::env::remove_var("QAQH_DATA_DIR") };
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn typed_read_image_keeps_base64_out_of_the_serialized_wire() {
        let output = ReadImageOutput {
            status: "ok".to_string(),
            source: "upload #0".to_string(),
            mime_type: "image/png".to_string(),
            width: 1,
            height: 1,
            base64_bytes: 4,
            image: Some(qaqh_tool_core::ToolImage {
                mime_type: "image/png".to_string(),
                data: "AAAA".to_string(),
            }),
        };
        let images = output.image.iter().cloned().collect::<Vec<_>>();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].data, "AAAA");

        let wire = serde_json::to_value(&output).expect("serialize read_image output");
        assert!(
            !wire.to_string().contains("AAAA"),
            "base64 must not leak into the serialized output: {wire}"
        );
        assert_eq!(wire["base64_bytes"], serde_json::json!(4));
    }

    #[test]
    fn missing_args_fail_without_session() {

        let result = handle_read_image(serde_json::json!({}));
        assert!(!result.is_success());
    }

    #[test]
    fn conflicting_sources_fail_before_registry_lookup() {
        let result = handle_read_image(json!({"image_index":0,"path":"image.png"}));
        assert!(!result.is_success());
        let text = serde_json::to_string(&result.payload).unwrap();
        assert!(text.contains("exactly one"), "{text}");
        assert!(!text.contains("not found in session"), "{text}");
    }

    #[test]
    fn png_magic_detected_and_encoded() {
        let bytes = test_png_bytes();
        assert_eq!(image_utils::detect_mime_from_bytes(&bytes), "image/png");
        let b64 = image_utils::encode_base64(&bytes);
        assert!(b64.starts_with("iVBORw0KGgo"));
    }
}
