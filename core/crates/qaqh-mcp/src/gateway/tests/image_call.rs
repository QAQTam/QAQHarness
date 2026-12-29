use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use qaqh_tool_core::v2::{AsyncTool, ContentRef2, ToolArtifact};

use super::super::{GwToolInfo, McpCallArgs, McpCallTool};
use super::{FakeOutcome, FakeTransport, default_blob_store, stub_context};

#[tokio::test]
async fn mcp_call_images_stay_on_the_artifact_and_out_of_the_text() {
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGMAAQAABQABDQottAAAAABJRU5ErkJggg==";
    let transport = Arc::new(FakeTransport {
        servers: vec!["cua-driver".to_string()],
        catalogs: HashMap::from([(
            "cua-driver".to_string(),
            vec![GwToolInfo {
                name: "screenshot".to_string(),
                description: "capture".to_string(),
                params: None,
            }],
        )]),
        outcome: FakeOutcome::OkImages(
            "desktop".to_string(),
            vec![qaqh_tool_core::ToolImage {
                mime_type: "image/png".to_string(),
                data: png.to_string(),
            }],
        ),
    });
    let tool = McpCallTool::new(transport, default_blob_store());
    let artifact = tool
        .run(
            stub_context(Duration::from_secs(5)),
            McpCallArgs {
                server: "cua-driver".to_string(),
                tool: "screenshot".to_string(),
                args: serde_json::json!({}),
            },
        )
        .await
        .expect("call must succeed");
    let ToolArtifact::External {
        payload,
        preview,
        images,
        ..
    } = &artifact
    else {
        panic!("External expected");
    };
    let ContentRef2::Inline { text } = payload else {
        panic!("short text stays inline");
    };
    assert_eq!(text, "desktop");
    assert!(!text.contains(png));
    assert!(preview.starts_with("[1 image(s) attached]"));
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].data, png);
}
