use qaqh_tool_core::ToolOutputPayload;
use qaqh_tool_core::v2::{ContentRef2, ToolArtifact};

pub(crate) fn attach(mut result: ToolOutputPayload, artifact: &ToolArtifact) -> ToolOutputPayload {
    match artifact {
        ToolArtifact::ImageArtifact {
            mime,
            image: ContentRef2::Inline { text },
            ..
        } => result.with_image(mime.clone(), text.clone()),
        ToolArtifact::External { images, .. } => {
            for image in images {
                result = result.with_image(image.mime_type.clone(), image.data.clone());
            }
            result
        }
        _ => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_tool_core::ToolImage;

    #[test]
    fn external_images_attach_without_entering_text() {
        let artifact = ToolArtifact::External {
            server: "cua-driver".to_string(),
            tool: "screenshot".to_string(),
            payload: ContentRef2::Inline {
                text: "desktop".to_string(),
            },
            preview: "[1 image(s) attached]\ndesktop".to_string(),
            images: vec![ToolImage {
                mime_type: "image/png".to_string(),
                data: "aGVsbG8=".to_string(),
            }],
        };
        let payload = attach(
            ToolOutputPayload::ok("[mcp cua-driver/screenshot] desktop"),
            &artifact,
        );
        assert_eq!(payload.images.len(), 1);
        assert_eq!(payload.images[0].mime_type, "image/png");
        assert_eq!(payload.images[0].data, "aGVsbG8=");
        assert!(!payload.text.contains("aGVsbG8="));
    }

    #[test]
    fn inline_image_artifact_still_attaches() {
        let artifact = ToolArtifact::ImageArtifact {
            source: "shot.png".to_string(),
            mime: "image/png".to_string(),
            image: ContentRef2::Inline {
                text: "aGVsbG8=".to_string(),
            },
        };
        let payload = attach(ToolOutputPayload::ok("loaded"), &artifact);
        assert_eq!(payload.images.len(), 1);
        assert_eq!(payload.images[0].data, "aGVsbG8=");
    }
}
