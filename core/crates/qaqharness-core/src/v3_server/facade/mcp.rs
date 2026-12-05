use qaqh_protocol::{McpRequest, McpResponse, McpRuntimeSnapshot, RpcError};

use super::CallContext;
use crate::v3_bridge::bad_request;

pub(crate) struct SkeletonMcp;

impl SkeletonMcp {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) async fn handle(
        &self,
        context: &CallContext,
        request: McpRequest,
    ) -> Result<McpResponse, RpcError> {
        handle(context, request).await
    }
}

pub(crate) async fn handle(
    _context: &CallContext,
    request: McpRequest,
) -> Result<McpResponse, RpcError> {
    match request {
        McpRequest::ListStatus => Ok(McpResponse::Status(McpRuntimeSnapshot {
            enabled: false,
            explicit_enabled: None,
            import_external: false,
            idle_shutdown_secs: 0,
            servers: Vec::new(),
        })),
        other => Err(bad_request(format!(
            "MCP 管理面在 skeleton 后端未接线（请求 {other:?}）"
        ))),
    }
}