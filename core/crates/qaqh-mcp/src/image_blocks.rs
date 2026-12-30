use base64::Engine;
use qaqh_tool_core::ToolImage;
use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};
use rmcp::model::ContentBlock;

pub(crate) const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub(crate) const MAX_IMAGES: usize = 4;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct McpImageError {
    pub reason: String,
}

pub(crate) fn split_mcp_content(
    blocks: &[ContentBlock],
) -> Result<(String, Vec<ToolImage>), McpImageError> {
    let mut parts = Vec::with_capacity(blocks.len());
    let mut images = Vec::new();
    let mut decoded_total = 0usize;
    for (index, block) in blocks.iter().enumerate() {
        match block {
            ContentBlock::Text(text) => parts.push(text.text.clone()),
            ContentBlock::Image(image) => {
                if images.len() >= MAX_IMAGES {
                    return Err(McpImageError {
                        reason: format!(
                            "image block {index} exceeds the limit of {MAX_IMAGES} images per MCP result"
                        ),
                    });
                }
                let accepted = accept_image(index, &image.mime_type, &image.data)?;
                decoded_total = decoded_total.saturating_add(accepted.decoded_len);
                if decoded_total > MAX_IMAGE_BYTES {
                    return Err(McpImageError {
                        reason: format!(
                            "image blocks exceed the {MAX_IMAGE_BYTES} byte decoded budget"
                        ),
                    });
                }
                images.push(ToolImage {
                    mime_type: accepted.mime_type,
                    data: accepted.data,
                });
            }
            ContentBlock::Audio(_) => parts.push("[audio content omitted]".to_owned()),
            ContentBlock::Resource(_) => parts.push("[embedded resource omitted]".to_owned()),
            ContentBlock::ResourceLink(_) => parts.push("[resource link omitted]".to_owned()),
            _ => parts.push("[non-text content block omitted]".to_owned()),
        }
    }
    let text = if parts.is_empty() {
        String::new()
    } else {
        parts.join("\n")
    };
    Ok((text, images))
}

pub(crate) fn reject_images(server: &str, tool: &str, error: McpImageError) -> ToolFailure {
    ToolFailure::new(
        ErrorStage::Execution,
        ToolErrorCode::mcp_fault(),
        ErrorDetail::McpFault {
            server: server.to_owned(),
            tool: tool.to_owned(),
            kind: qaqh_tool_core::v2::McpFaultKind::UpstreamError,
        },
    )
    .with_cause(error.reason)
    .with_hint("MCP image blocks must be png, jpeg, gif, webp, or bmp under 20 MiB")
}

pub(crate) fn preview_with_images(text: &str, image_count: usize, limit: usize) -> String {
    let total_chars = text.chars().count();
    let body = if total_chars > limit {
        let head: String = text.chars().take(limit).collect();
        let omitted = total_chars - limit;
        format!("{head}\n[... {omitted} chars omitted; full payload externalized ...]")
    } else {
        text.to_owned()
    };
    if image_count == 0 {
        body
    } else {
        format!("[{image_count} image(s) attached]\n{body}")
    }
}

struct AcceptedImage {
    mime_type: String,
    data: String,
    decoded_len: usize,
}

fn accept_image(index: usize, mime: &str, data: &str) -> Result<AcceptedImage, McpImageError> {
    let Some(mime_type) = canonical_mime(mime) else {
        return Err(McpImageError {
            reason: format!(
                "image block {index} has unsupported mime {}",
                mime_label(mime)
            ),
        });
    };
    let stripped = strip_ws(data);
    if stripped.is_empty() {
        return Err(McpImageError {
            reason: format!("image block {index} is empty"),
        });
    }
    let encoded_cap = MAX_IMAGE_BYTES.div_ceil(3).saturating_mul(4);
    if stripped.len() > encoded_cap {
        return Err(McpImageError {
            reason: format!(
                "image block {index} exceeds the {MAX_IMAGE_BYTES} byte decoded budget"
            ),
        });
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(stripped.as_bytes())
        .map_err(|_| McpImageError {
            reason: format!("image block {index} is not standard base64"),
        })?;
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return Err(McpImageError {
            reason: format!(
                "image block {index} exceeds the {MAX_IMAGE_BYTES} byte decoded budget"
            ),
        });
    }
    if !magic_ok(mime_type, &bytes) {
        return Err(McpImageError {
            reason: format!("image block {index} bytes do not match {mime_type}"),
        });
    }
    Ok(AcceptedImage {
        mime_type: mime_type.to_owned(),
        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        decoded_len: bytes.len(),
    })
}

fn canonical_mime(raw: &str) -> Option<&'static str> {
    let base = raw.trim().split(';').next().map(str::trim).unwrap_or("");
    match base.to_ascii_lowercase().as_str() {
        "image/png" => Some("image/png"),
        "image/jpeg" | "image/jpg" => Some("image/jpeg"),
        "image/gif" => Some("image/gif"),
        "image/webp" => Some("image/webp"),
        "image/bmp" => Some("image/bmp"),
        _ => None,
    }
}

fn mime_label(raw: &str) -> String {
    let mut label: String = raw.trim().chars().take(64).collect();
    if label.is_empty() {
        label.push_str("(empty)");
    }
    label
}

fn strip_ws(data: &str) -> String {
    if data.bytes().any(|byte| byte.is_ascii_whitespace()) {
        data.chars()
            .filter(|ch| !ch.is_ascii_whitespace())
            .collect()
    } else {
        data.to_owned()
    }
}

fn magic_ok(mime: &str, bytes: &[u8]) -> bool {
    match mime {
        "image/png" => bytes.starts_with(b"\x89PNG"),
        "image/jpeg" => matches!(bytes, [0xFF, 0xD8, 0xFF, ..]),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.len() >= 12 && bytes.starts_with(b"RIFF") && bytes[8..12] == *b"WEBP",
        "image/bmp" => bytes.starts_with(b"BM"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGMAAQAABQABDQottAAAAABJRU5ErkJggg==";

    #[test]
    fn png_and_text_keep_pixels_out_of_the_text() {
        let blocks = vec![
            ContentBlock::text("desktop"),
            ContentBlock::image(format!("\n{PNG}\n"), "image/png; charset=binary"),
        ];
        let (text, images) = split_mcp_content(&blocks).expect("png");
        assert_eq!(text, "desktop");
        assert!(!text.contains("omitted"));
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime_type, "image/png");
        assert_eq!(images[0].data, PNG);
    }

    #[test]
    fn jpeg_alias_is_canonical() {
        let data = base64::engine::general_purpose::STANDARD.encode([0xFF, 0xD8, 0xFF, 0xD9]);
        let blocks = vec![ContentBlock::image(data.clone(), "image/jpg")];
        let (text, images) = split_mcp_content(&blocks).expect("jpeg");
        assert!(text.is_empty());
        assert_eq!(images[0].mime_type, "image/jpeg");
        assert_eq!(images[0].data, data);
    }

    #[test]
    fn audio_stays_a_placeholder_and_bad_images_fail() {
        let blocks = vec![ContentBlock::audio("AAAA", "audio/wav")];
        let (text, images) = split_mcp_content(&blocks).expect("audio");
        assert_eq!(text, "[audio content omitted]");
        assert!(images.is_empty());

        let bad = vec![ContentBlock::image("@@@@", "image/png")];
        let error = split_mcp_content(&bad).expect_err("bad base64");
        assert!(error.reason.contains("not standard base64"));

        let mismatch = vec![ContentBlock::image(
            base64::engine::general_purpose::STANDARD.encode(b"not-a-png"),
            "image/png",
        )];
        let error = split_mcp_content(&mismatch).expect_err("magic");
        assert!(error.reason.contains("do not match"));

        let unknown = vec![ContentBlock::image(PNG, "image/svg+xml")];
        let error = split_mcp_content(&unknown).expect_err("mime");
        assert!(error.reason.contains("unsupported mime"));
    }

    #[test]
    fn fifth_image_and_oversized_payload_fail_closed() {
        let blocks = vec![ContentBlock::image(PNG, "image/png"); 5];
        let error = split_mcp_content(&blocks).expect_err("count");
        assert!(error.reason.contains("exceeds the limit"));

        let huge = "A".repeat(MAX_IMAGE_BYTES.div_ceil(3).saturating_mul(4) + 1);
        let blocks = vec![ContentBlock::image(huge, "image/png")];
        let error = split_mcp_content(&blocks).expect_err("size");
        assert!(error.reason.contains("decoded budget"));
    }
}
