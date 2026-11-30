
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use rmcp::RoleServer;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, ServiceExt};
use serde_json::json;

#[derive(Debug, Default, Clone)]
struct MockServer;

impl ServerHandler for MockServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.server_info.name = "m0-mock".into();
        info.server_info.version = "0.1.0".into();
        info.instructions = Some("M0 spike mock server".into());
        info
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        let schema = json!({
            "type": "object",
            "properties": { "text": { "type": "string" } },
            "required": ["text"],
        });
        let tool = Tool::new(
            "echo",
            "echo back the input text",
            Arc::new(schema.as_object().expect("schema is object").clone()),
        );
        Ok(ListToolsResult::with_all_items(vec![tool]))
    }
}

use std::sync::Arc;

#[tokio::test]
async fn initialize_and_list_tools_over_in_memory_transport()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {

    tokio::time::timeout(Duration::from_secs(10), async {

        let (client_half, server_half) = tokio::io::duplex(64 * 1024);
        let (c_read, c_write) = tokio::io::split(client_half);
        let (s_read, s_write) = tokio::io::split(server_half);

        let server_task = tokio::spawn(async move {
            let service = match MockServer.serve((s_read, s_write)).await {
                Ok(s) => s,
                Err(e) => return Err(format!("server init failed: {e}")),
            };
            match service.waiting().await {
                Ok(_reason) => Ok(()),
                Err(e) => Err(format!("server wait failed: {e}")),
            }
        });

        let client = ().serve((c_read, c_write)).await?;

        let tools = client.list_all_tools().await?;
        assert_eq!(tools.len(), 1, "mock server 应暴露恰好 1 个工具");
        assert_eq!(tools[0].name, "echo", "工具名应为 echo");
        assert!(
            tools[0].input_schema.contains_key("properties"),
            "input_schema 应为 JSON Schema object"
        );

        client.cancel().await?;
        let outcome = server_task
            .await
            .map_err(|e| format!("server task panicked: {e}"))?;
        assert!(outcome.is_ok(), "server side error: {outcome:?}");

        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await
    .expect("spike 在 10s 内未完成——握手挂死")?;
    Ok(())
}
