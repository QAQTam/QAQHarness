
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::manager::McpManager;
use crate::{McpError, McpErrorKind};
use qaqh_tool_core::tool_api::{CancellationToken, ToolCallContext};
use qaqh_tool_core::v2::{
    ArtifactBlobStore, AsyncTool, BoxToolFuture, ErrorDetail, ErrorStage, McpServerCatalog,
    McpToolInfo, OpaqueBoundary, ResourceScope, ToolArtifact, ToolErrorCode, ToolFailure,
    extern_text_if_large,
};

pub const MCP_LIST_TOOL: &str = "mcp_list";

pub const MCP_CALL_TOOL: &str = "mcp_call";

const MAX_CALL_TIMEOUT_SECS: u64 = 3600;

const EXTERNAL_PREVIEW_CHARS: usize = 12_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GwToolInfo {
    pub name: String,
    pub description: String,
    pub params: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GwCallOutcome {
    pub text: String,
    pub images: Vec<qaqh_tool_core::ToolImage>,
    pub is_error: bool,
}

pub trait GatewayTransport: Send + Sync + 'static {

    fn authorized_servers(&self) -> Vec<String>;

    fn list_tools(
        &self,
        server: String,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<GwToolInfo>, ToolFailure>> + Send>>;

    fn call_tool(
        &self,
        server: String,
        tool: String,
        args: serde_json::Value,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<GwCallOutcome, ToolFailure>> + Send>>;
}

pub struct ManagerTransport {
    pub manager: Arc<McpManager>,
}

fn mcp_error_to_failure(error: McpError) -> ToolFailure {
    let stage = match error.kind {
        McpErrorKind::Cancelled => ErrorStage::Cancelled,
        McpErrorKind::Timeout => ErrorStage::Timeout,
        _ => ErrorStage::Transport,
    };
    ToolFailure::new(
        stage,
        ToolErrorCode::mcp_fault(),
        ErrorDetail::McpFault {
            server: String::new(),
            tool: String::new(),
            kind: fault_kind_for(&error.kind),
        },
    )
    .with_cause(error.message)
}

fn fault_kind_for(kind: &McpErrorKind) -> qaqh_tool_core::v2::McpFaultKind {
    match kind {
        McpErrorKind::Cancelled => qaqh_tool_core::v2::McpFaultKind::Denied,
        McpErrorKind::Timeout => qaqh_tool_core::v2::McpFaultKind::Timeout,
        McpErrorKind::NotFound => qaqh_tool_core::v2::McpFaultKind::ToolUnknown,
        _ => qaqh_tool_core::v2::McpFaultKind::UpstreamError,
    }
}

impl GatewayTransport for ManagerTransport {
    fn authorized_servers(&self) -> Vec<String> {
        self.manager.enabled_servers()
    }

    fn list_tools(
        &self,
        server: String,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<GwToolInfo>, ToolFailure>> + Send>> {
        let manager = Arc::clone(&self.manager);
        Box::pin(async move {
            let allowed = manager
                .server_config(&server)
                .and_then(|cfg| cfg.tools)
                .map(|tools| tools.into_iter().collect::<std::collections::BTreeSet<_>>());
            let conn = manager
                .get_or_connect(&server)
                .await
                .map_err(|error| mcp_error_to_failure(error).with_server(&server))?;

            conn.refresh_tools_cache().await;
            let tools = conn.cached_tools().ok_or_else(|| {
                ToolFailure::new(
                    ErrorStage::Transport,
                    ToolErrorCode::mcp_fault(),
                    ErrorDetail::McpFault {
                        server: server.clone(),
                        tool: String::new(),
                        kind: qaqh_tool_core::v2::McpFaultKind::UpstreamError,
                    },
                )
                .with_hint("server connected but tool catalog is not cached yet; retry mcp_list")
            })?;
            Ok(tools
                .iter()
                .filter(|tool| match &allowed {
                    Some(allowlist) => allowlist.contains(tool.name.as_ref()),
                    None => true,
                })
                .map(|tool| GwToolInfo {
                    name: tool.name.to_string(),
                    description: tool.description.as_deref().unwrap_or_default().to_owned(),
                    params: compact_param_rules(tool.input_schema.as_ref()),
                })
                .collect())
        })
    }

    fn call_tool(
        &self,
        server: String,
        tool: String,
        args: serde_json::Value,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<GwCallOutcome, ToolFailure>> + Send>> {
        let manager = Arc::clone(&self.manager);
        Box::pin(async move {
            let allowlist = manager
                .server_config(&server)
                .and_then(|cfg| cfg.tools)
                .map(|tools| tools.into_iter().collect::<std::collections::BTreeSet<_>>());
            if let Some(allowlist) = &allowlist
                && !allowlist.contains(&tool)
            {
                return Err(ToolFailure::new(
                    ErrorStage::Policy,
                    ToolErrorCode::policy_denied(),
                    ErrorDetail::PolicyDenied {
                        reason: format!(
                            "MCP tool {tool:?} is not in the allowlist of server {server:?}"
                        ),
                    },
                )
                .with_hint(format!(
                    "configured allowlist: {:?}",
                    allowlist.iter().collect::<Vec<_>>()
                )));
            }
            let conn = manager
                .get_or_connect(&server)
                .await
                .map_err(|error| mcp_error_to_failure(error).with_server(&server))?;
            let json_args = match args {
                serde_json::Value::Object(map) => Some(map),

                serde_json::Value::Null => Some(serde_json::Map::new()),
                other => {
                    return Err(ToolFailure::new(
                        ErrorStage::ArgsDecode,
                        ToolErrorCode::field_violation(),
                        ErrorDetail::FieldViolation {
                            field: "args".to_string(),
                            reason: format!(
                                "mcp_call args must be a JSON object, got: {other}"
                            ),
                        },
                    )
                    .with_hint("pass an object (possibly empty) as args"));
                }
            };
            let outcome = tokio::select! {
                result = conn.call_tool(&tool, json_args, timeout) => {
                    result.map_err(|error| mcp_error_to_failure(error).with_server(&server))?
                }
                _ = cancel.cancelled() => {
                    conn.try_send_cancelled(&format!("{tool}: caller cancelled"));
                    return Err(ToolFailure::new(
                        ErrorStage::Cancelled,
                        ToolErrorCode::cancelled(),
                        ErrorDetail::McpFault {
                            server,
                            tool,
                            kind: qaqh_tool_core::v2::McpFaultKind::Denied,
                        },
                    )
                    .with_hint("the call was cancelled; the server was asked to stop"));
                }
                _ = tokio::time::sleep(timeout) => {
                    conn.try_send_cancelled(&format!("{tool}: client-side timeout"));
                    return Err(ToolFailure::new(
                        ErrorStage::Timeout,
                        ToolErrorCode::timeout(),
                        ErrorDetail::McpFault {
                            server,
                            tool,
                            kind: qaqh_tool_core::v2::McpFaultKind::Timeout,
                        },
                    )
                    .with_cause("client-side timeout elapsed; server may still be executing")
                    .with_hint("do not blindly resend until the server settles; audit marks this Indeterminate"));
                }
            };
            let (text, images) = crate::image_blocks::split_mcp_content(&outcome.content)
                .map_err(|error| crate::image_blocks::reject_images(&server, &tool, error))?;
            let is_error = outcome.is_error.unwrap_or(false);
            Ok(GwCallOutcome {
                text,
                images,
                is_error,
            })
        })
    }
}

pub(crate) fn compact_param_rules(
    schema: &serde_json::Map<String, serde_json::Value>,
) -> Option<String> {
    let props = schema.get("properties")?.as_object()?;
    if props.is_empty() {
        return None;
    }
    let required: std::collections::HashSet<&str> = schema
        .get("required")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .collect();
    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort();
    let fields: Vec<String> = keys
        .into_iter()
        .take(12)
        .map(|name| {
            let ty = props[name]
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("any");
            let req = if required.contains(name.as_str()) {
                "*"
            } else {
                "?"
            };
            format!("{name}{req}: {ty}")
        })
        .collect();
    let suffix = if props.len() > 12 { ", ..." } else { "" };
    Some(format!("{{{}{suffix}}}", fields.join(", ")))
}

trait WithServer {

    fn with_server(self, server: &str) -> ToolFailure;
}

impl WithServer for ToolFailure {
    fn with_server(mut self, server: &str) -> ToolFailure {
        if let ErrorDetail::McpFault { server: slot, .. } = &mut self.detail {
            *slot = server.to_string();
        }
        self
    }
}

pub struct McpListTool {
    transport: Arc<dyn GatewayTransport>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpListArgs {
    /// Limit to one authorized server. Omit to list all.
    #[serde(default)]
    pub server: Option<String>,
    /// Substring filter on tool name/description (case-insensitive).
    #[serde(default)]
    pub query: Option<String>,
}

impl McpListTool {
    pub fn new(transport: Arc<dyn GatewayTransport>) -> Self {
        Self { transport }
    }
}

impl AsyncTool for McpListTool {
    type Args = McpListArgs;

    fn spec(&self) -> qaqh_tool_core::v2::ToolSpec {
        qaqh_tool_core::v2::ToolSpec {
            name: qaqh_tool_core::tool_api::ToolName::new(MCP_LIST_TOOL)
                .expect("mcp_list is a valid tool name"),
            domain: qaqh_tool_core::v2::ToolDomain::Mcp,
            description: "List authorized MCP server tools and parameters.".to_string(),
            category: qaqh_config_schema::policy::ToolCategory::Read,
            risk: qaqh_tool_core::ToolRisk::ReadOnly,
            capabilities: {
                let mut caps = qaqh_tool_core::tool_api::ToolCapabilities::default();
                caps.concurrency = qaqh_tool_core::tool_api::Concurrency::Parallel;
                caps
            },
            output_budget: qaqh_tool_core::tool_api::OutputBudget::default(),
            default_timeout: Duration::from_secs(30),
        }
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["mcp", "server", "external", "codegraph", "discover"]
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, _ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let transport = Arc::clone(&self.transport);
        Box::pin(async move {
            let authorized = transport.authorized_servers();

            if let Some(requested) = &args.server
                && !authorized.iter().any(|s| s == requested)
            {
                return Err(ToolFailure::new(
                    ErrorStage::Policy,
                    ToolErrorCode::policy_denied(),
                    ErrorDetail::PolicyDenied {
                        reason: format!("MCP server {requested:?} is not authorized"),
                    },
                )
                .with_hint(format!("authorized servers: {authorized:?}")));
            }
            let targets: Vec<String> = match &args.server {
                Some(server) => vec![server.clone()],
                None => authorized.clone(),
            };
            let mut servers = Vec::with_capacity(targets.len());
            for server in targets {
                let tools = transport.list_tools(server.clone()).await?;
                let mut infos: Vec<McpToolInfo> = tools
                    .into_iter()
                    .map(|tool| McpToolInfo {
                        name: tool.name,
                        description: tool.description,
                        params: tool.params,
                    })
                    .collect();
                if let Some(query) = &args.query {
                    let needle = query.to_lowercase();
                    infos.retain(|tool| {
                        tool.name.to_lowercase().contains(&needle)
                            || tool.description.to_lowercase().contains(&needle)
                    });
                }
                servers.push(McpServerCatalog {
                    server,
                    tools: infos,
                });
            }
            Ok(ToolArtifact::McpCatalog { servers })
        })
    }
}

pub struct McpCallTool {
    transport: Arc<dyn GatewayTransport>,
    blobs: Arc<dyn ArtifactBlobStore>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpCallArgs {
    /// Authorized MCP server name (see mcp_list).
    pub server: String,
    /// Upstream tool name as listed by mcp_list.
    pub tool: String,
    /// Upstream arguments object (possibly empty).
    #[serde(default)]
    #[schemars(with = "serde_json::Map<String, serde_json::Value>")]
    pub args: serde_json::Value,
}

impl McpCallTool {
    pub fn new(
        transport: Arc<dyn GatewayTransport>,
        blobs: Arc<dyn ArtifactBlobStore>,
    ) -> Self {
        Self { transport, blobs }
    }
}

impl AsyncTool for McpCallTool {
    type Args = McpCallArgs;

    fn spec(&self) -> qaqh_tool_core::v2::ToolSpec {
        qaqh_tool_core::v2::ToolSpec {
            name: qaqh_tool_core::tool_api::ToolName::new(MCP_CALL_TOOL)
                .expect("mcp_call is a valid tool name"),
            domain: qaqh_tool_core::v2::ToolDomain::Mcp,
            description: "Call a tool on an authorized MCP server.".to_string(),
            category: qaqh_config_schema::policy::ToolCategory::Exec,
            risk: qaqh_tool_core::ToolRisk::Administrative,
            capabilities: {
                let mut caps = qaqh_tool_core::tool_api::ToolCapabilities::default();
                caps.concurrency = qaqh_tool_core::tool_api::Concurrency::Exclusive;
                caps
            },
            output_budget: qaqh_tool_core::tool_api::OutputBudget::default(),
            default_timeout: Duration::from_secs(60),
        }
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["mcp", "server", "external", "codegraph", "invoke"]
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        ResourceScope::Opaque(OpaqueBoundary::ExternalMcp {
            server: args.server.clone(),
        })
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let transport = Arc::clone(&self.transport);
        let blobs = Arc::clone(&self.blobs);
        Box::pin(async move {

            let authorized = transport.authorized_servers();
            if !authorized.iter().any(|s| *s == args.server) {
                return Err(ToolFailure::new(
                    ErrorStage::Policy,
                    ToolErrorCode::policy_denied(),
                    ErrorDetail::PolicyDenied {
                        reason: format!("MCP server {:?} is not authorized", args.server),
                    },
                )
                .with_hint(format!("authorized servers: {authorized:?}")));
            }

            let catalog = transport.list_tools(args.server.clone()).await?;
            if !catalog.iter().any(|tool| tool.name == args.tool) {
                let known: Vec<String> =
                    catalog.iter().map(|tool| tool.name.clone()).collect();
                return Err(ToolFailure::new(
                    ErrorStage::Policy,
                    ToolErrorCode::mcp_fault(),
                    ErrorDetail::McpFault {
                        server: args.server.clone(),
                        tool: args.tool.clone(),
                        kind: qaqh_tool_core::v2::McpFaultKind::ToolUnknown,
                    },
                )
                .with_hint(format!(
                    "tool {:?} is not in the latest catalog of {:?}; known tools: {known:?} (call mcp_list to refresh)",
                    args.tool, args.server
                )));
            }

            let timeout_secs = (!ctx.timeout.is_zero()).then(|| ctx.timeout.as_secs());
            let timeout = Duration::from_secs(
                timeout_secs.unwrap_or(60).clamp(1, MAX_CALL_TIMEOUT_SECS),
            );
            let outcome = transport
                .call_tool(
                    args.server.clone(),
                    args.tool.clone(),
                    args.args.clone(),
                    timeout,
                    ctx.cancellation.clone(),
                )
                .await?;

            if outcome.is_error {
                let mut hint = format!(
                    "upstream reported failure: {}",
                    crate::image_blocks::preview_with_images(&outcome.text, 0, EXTERNAL_PREVIEW_CHARS)
                );
                let image_count = outcome.images.len();
                if image_count > 0 {
                    hint.push_str(&format!(" ({image_count} image(s) attached)"));
                }
                return Err(ToolFailure::new(
                    ErrorStage::Execution,
                    ToolErrorCode::mcp_fault(),
                    ErrorDetail::McpFault {
                        server: args.server.clone(),
                        tool: args.tool.clone(),
                        kind: qaqh_tool_core::v2::McpFaultKind::UpstreamError,
                    },
                )
                .with_hint(hint)
                .with_cause(outcome.text.clone())
                .with_images(outcome.images));
            }

            let payload = extern_text_if_large(outcome.text.clone(), blobs.as_ref())?;
            let preview = crate::image_blocks::preview_with_images(
                &outcome.text,
                outcome.images.len(),
                EXTERNAL_PREVIEW_CHARS,
            );
            Ok(ToolArtifact::External {
                server: args.server,
                tool: args.tool,
                payload,
                preview,
                images: outcome.images,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use qaqh_tool_core::v2::ContentRef2;

    fn default_blob_store() -> Arc<dyn ArtifactBlobStore> {
        Arc::new(qaqh_tool_core::v2::InMemoryBlobStore::default())
    }

    struct FakeTransport {
        servers: Vec<String>,
        catalogs: HashMap<String, Vec<GwToolInfo>>,
        outcome: FakeOutcome,
    }

    enum FakeOutcome {
        Ok(String),
        OkImages(String, Vec<qaqh_tool_core::ToolImage>),
        UpstreamError(String),
        UpstreamErrorImages(String, Vec<qaqh_tool_core::ToolImage>),
        Timeout(Duration),
    }

    impl GatewayTransport for FakeTransport {
        fn authorized_servers(&self) -> Vec<String> {
            self.servers.clone()
        }
        fn list_tools(
            &self,
            server: String,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<GwToolInfo>, ToolFailure>> + Send>> {
            let catalog = self.catalogs.get(&server).cloned();
            Box::pin(async move {
                catalog.ok_or_else(|| {
                    ToolFailure::new(
                        ErrorStage::Transport,
                        ToolErrorCode::mcp_fault(),
                        ErrorDetail::McpFault {
                            server,
                            tool: String::new(),
                            kind: qaqh_tool_core::v2::McpFaultKind::ServerUnknown,
                        },
                    )
                })
            })
        }
        fn call_tool(
            &self,
            server: String,
            tool: String,
            _args: serde_json::Value,
            _timeout: Duration,
            _cancel: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<GwCallOutcome, ToolFailure>> + Send>> {
            match &self.outcome {
                FakeOutcome::Ok(text) => {
                    let text = text.clone();
                    Box::pin(async move {
                        Ok(GwCallOutcome {
                            text,
                            images: Vec::new(),
                            is_error: false,
                        })
                    })
                }
                FakeOutcome::OkImages(text, images) => {
                    let text = text.clone();
                    let images = images.clone();
                    Box::pin(async move {
                        Ok(GwCallOutcome {
                            text,
                            images,
                            is_error: false,
                        })
                    })
                }
                FakeOutcome::UpstreamError(text) => {
                    let text = text.clone();
                    Box::pin(async move {
                        Ok(GwCallOutcome {
                            text,
                            images: Vec::new(),
                            is_error: true,
                        })
                    })
                }
                FakeOutcome::UpstreamErrorImages(text, images) => {
                    let text = text.clone();
                    let images = images.clone();
                    Box::pin(async move {
                        Ok(GwCallOutcome {
                            text,
                            images,
                            is_error: true,
                        })
                    })
                }
                FakeOutcome::Timeout(duration) => {
                    let duration = *duration;
                    Box::pin(async move {
                        tokio::time::sleep(duration).await;
                        Err(ToolFailure::new(
                            ErrorStage::Timeout,
                            ToolErrorCode::timeout(),
                            ErrorDetail::McpFault {
                                server,
                                tool,
                                kind: qaqh_tool_core::v2::McpFaultKind::Timeout,
                            },
                        )
                        .with_cause("client-side timeout elapsed; server may still be executing"))
                    })
                }
            }
        }
    }

    fn fake_tools() -> Vec<GwToolInfo> {
        vec![
            GwToolInfo {
                name: "grep".to_string(),
                description: "search files".to_string(),
                params: Some("{pattern*: string}".to_string()),
            },
            GwToolInfo {
                name: "deploy".to_string(),
                description: "ship to production".to_string(),
                params: None,
            },
        ]
    }

    fn stub_context(timeout: Duration) -> Arc<ToolCallContext> {
        Arc::new(ToolCallContext {
            call_id: "call-gw".to_string(),
            session_id: "session-gw".to_string(),
            workspace_root: std::path::PathBuf::from("/tmp/qaqh-mcp-gw"),
            permission_level: qaqh_config_schema::policy::PermissionLevel::WorkspaceWrite,
            sandbox: qaqh_tool_core::tool_api::SandboxMode::Main,
            sandbox_spec: qaqh_tool_core::tool_api::SandboxSpec::disabled(),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout,
            cancellation: CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: qaqh_tool_core::tool_api::ToolCallSource::Model,
        })
    }

    #[tokio::test]
    async fn mcp_list_lists_all_authorized_servers_and_filters_by_query() {
        let tool = McpListTool::new(Arc::new(FakeTransport {
            servers: vec!["files".to_string(), "ops".to_string()],
            catalogs: HashMap::from([
                ("files".to_string(), fake_tools()),
                ("ops".to_string(), vec![]),
            ]),
            outcome: FakeOutcome::Ok(String::new()),
        }));
        let artifact = tool
            .run(
                stub_context(Duration::from_secs(5)),
                McpListArgs {
                    server: None,
                    query: Some("GREP".to_string()),
                },
            )
            .await
            .expect("list must succeed");
        let ToolArtifact::McpCatalog { servers } = &artifact else {
            panic!("mcp_list yields McpCatalog");
        };

        assert_eq!(servers.len(), 2);
        let files = servers.iter().find(|s| s.server == "files").unwrap();
        assert_eq!(files.tools.len(), 1);
        assert_eq!(files.tools[0].name, "grep");
        assert_eq!(files.tools[0].params.as_deref(), Some("{pattern*: string}"));
    }

    #[test]
    fn compact_param_rules_summarizes_required_and_optional_properties() {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string" },
                "limit": { "type": "integer" }
            }
        });
        let map = schema.as_object().expect("schema object");
        assert_eq!(
            compact_param_rules(map).as_deref(),
            Some("{limit?: integer, path*: string}")
        );
        let empty = serde_json::Map::new();
        assert_eq!(compact_param_rules(&empty), None);
    }

    #[tokio::test]
    async fn mcp_list_rejects_unauthorized_server_fail_closed() {
        let tool = McpListTool::new(Arc::new(FakeTransport {
            servers: vec!["files".to_string()],
            catalogs: HashMap::new(),
            outcome: FakeOutcome::Ok(String::new()),
        }));
        let error = tool
            .run(
                stub_context(Duration::from_secs(5)),
                McpListArgs {
                    server: Some("rogue".to_string()),
                    query: None,
                },
            )
            .await
            .expect_err("unauthorized server must be denied");
        assert_eq!(error.stage, ErrorStage::Policy);
        assert!(matches!(error.detail, ErrorDetail::PolicyDenied { .. }));
    }

    #[tokio::test]
    async fn mcp_call_rejects_unauthorized_server_and_unknown_tool() {
        let transport = Arc::new(FakeTransport {
            servers: vec!["files".to_string()],
            catalogs: HashMap::from([("files".to_string(), fake_tools())]),
            outcome: FakeOutcome::Ok(String::new()),
        });
        let tool = McpCallTool::new(transport, default_blob_store());

        let error = tool
            .run(
                stub_context(Duration::from_secs(5)),
                McpCallArgs {
                    server: "rogue".to_string(),
                    tool: "grep".to_string(),
                    args: serde_json::json!({}),
                },
            )
            .await
            .expect_err("unauthorized server must be denied");
        assert_eq!(error.stage, ErrorStage::Policy);
        assert!(matches!(
            error.detail,
            ErrorDetail::PolicyDenied { .. }
        ));

        let error = tool
            .run(
                stub_context(Duration::from_secs(5)),
                McpCallArgs {
                    server: "files".to_string(),
                    tool: "shell".to_string(),
                    args: serde_json::json!({}),
                },
            )
            .await
            .expect_err("unknown upstream tool must be denied");
        assert_eq!(error.stage, ErrorStage::Policy);
        let ErrorDetail::McpFault { server, tool, kind } = error.detail else {
            panic!("McpFault expected");
        };
        assert_eq!((server.as_str(), tool.as_str()), ("files", "shell"));
        assert!(matches!(
            kind,
            qaqh_tool_core::v2::McpFaultKind::ToolUnknown
        ));
    }

    #[tokio::test]
    async fn mcp_call_success_yields_external_artifact_with_preview() {
        let transport = Arc::new(FakeTransport {
            servers: vec!["files".to_string()],
            catalogs: HashMap::from([("files".to_string(), fake_tools())]),
            outcome: FakeOutcome::Ok("{\"result\": 42}".to_string()),
        });
        let tool = McpCallTool::new(transport, default_blob_store());
        let artifact = tool
            .run(
                stub_context(Duration::from_secs(5)),
                McpCallArgs {
                    server: "files".to_string(),
                    tool: "grep".to_string(),
                    args: serde_json::json!({ "pattern": "x" }),
                },
            )
            .await
            .expect("call must succeed");
        let ToolArtifact::External {
            server,
            tool,
            payload,
            preview,
            images,
        } = &artifact
        else {
            panic!("External expected");
        };
        assert_eq!((server.as_str(), tool.as_str()), ("files", "grep"));
        assert!(matches!(payload, ContentRef2::Inline { .. }));
        assert_eq!(preview, "{\"result\": 42}");
        assert!(images.is_empty());
    }

    mod image_call;

    #[tokio::test]
    async fn mcp_call_big_payload_is_externalized_through_blob_boundary() {
        let big = "y".repeat(40 * 1024);
        let transport = Arc::new(FakeTransport {
            servers: vec!["files".to_string()],
            catalogs: HashMap::from([("files".to_string(), fake_tools())]),
            outcome: FakeOutcome::Ok(big.clone()),
        });
        let store = Arc::new(qaqh_tool_core::v2::InMemoryBlobStore::default());
        let tool = McpCallTool::new(transport, store.clone());
        let artifact = tool
            .run(
                stub_context(Duration::from_secs(5)),
                McpCallArgs {
                    server: "files".to_string(),
                    tool: "grep".to_string(),
                    args: serde_json::json!({}),
                },
            )
            .await
            .expect("call must succeed");
        let ToolArtifact::External { payload, .. } = &artifact else {
            panic!("External expected");
        };
        let ContentRef2::Blob { hash, len } = payload else {
            panic!("40 KiB payload must be externalized");
        };
        assert_eq!(*len, 40 * 1024);
        let roundtrip = store.get(hash).expect("blob roundtrip");
        assert_eq!(roundtrip, big.as_bytes());
    }

    #[tokio::test]
    async fn mcp_call_upstream_error_becomes_precise_failure() {
        let transport = Arc::new(FakeTransport {
            servers: vec!["files".to_string()],
            catalogs: HashMap::from([("files".to_string(), fake_tools())]),
            outcome: FakeOutcome::UpstreamError("boom: bad input".to_string()),
        });
        let tool = McpCallTool::new(transport, default_blob_store());
        let error = tool
            .run(
                stub_context(Duration::from_secs(5)),
                McpCallArgs {
                    server: "files".to_string(),
                    tool: "grep".to_string(),
                    args: serde_json::json!({}),
                },
            )
            .await
            .expect_err("upstream error must surface");
        assert_eq!(error.stage, ErrorStage::Execution);
        let ErrorDetail::McpFault { kind, .. } = error.detail else {
            panic!("McpFault expected");
        };
        assert!(matches!(
            kind,
            qaqh_tool_core::v2::McpFaultKind::UpstreamError
        ));
        assert!(error.recovery_hint.unwrap_or_default().contains("boom"));
        assert!(error
            .internal_cause_chain
            .iter()
            .any(|cause| cause.contains("boom")));
    }

    #[tokio::test]
    async fn mcp_call_timeout_yields_timeout_stage_with_unknown_side_effects() {
        let transport = Arc::new(FakeTransport {
            servers: vec!["files".to_string()],
            catalogs: HashMap::from([("files".to_string(), fake_tools())]),
            outcome: FakeOutcome::Timeout(Duration::from_millis(200)),
        });
        let tool = McpCallTool::new(transport, default_blob_store());
        let error = tool
            .run(
                stub_context(Duration::from_millis(50)),
                McpCallArgs {
                    server: "files".to_string(),
                    tool: "deploy".to_string(),
                    args: serde_json::json!({}),
                },
            )
            .await
            .expect_err("timeout must surface");
        assert_eq!(error.stage, ErrorStage::Timeout);
        let ErrorDetail::McpFault { kind, .. } = error.detail else {
            panic!("McpFault expected");
        };
        assert!(matches!(kind, qaqh_tool_core::v2::McpFaultKind::Timeout));
        assert!(error
            .internal_cause_chain
            .iter()
            .any(|cause| cause.contains("may still be executing")));
    }

    #[test]
    fn mcp_call_resources_are_opaque_external_mcp_from_typed_args() {
        let transport = Arc::new(FakeTransport {
            servers: vec!["files".to_string()],
            catalogs: HashMap::new(),
            outcome: FakeOutcome::Ok(String::new()),
        });
        let tool = McpCallTool::new(transport, default_blob_store());
        let scope = tool.resources(&McpCallArgs {
            server: "files".to_string(),
            tool: "grep".to_string(),
            args: serde_json::json!({}),
        });
        assert!(scope.requires_exclusive());
        assert_eq!(
            scope,
            ResourceScope::Opaque(OpaqueBoundary::ExternalMcp {
                server: "files".to_string()
            })
        );
    }

    #[test]
    fn mcp_call_schema_declares_args_as_object() {
        let transport = Arc::new(FakeTransport {
            servers: vec![],
            catalogs: HashMap::new(),
            outcome: FakeOutcome::Ok(String::new()),
        });
        let erased = qaqh_tool_core::v2::ErasedAsyncTool::erase(McpCallTool::new(
            transport,
            default_blob_store(),
        ));
        assert_eq!(
            erased.input_schema()["properties"]["args"]["type"],
            serde_json::json!("object"),
            "mcp_call.args must declare type=object, got: {}",
            erased.input_schema()
        );
    }

    #[test]
    fn mcp_image_block_is_not_dropped_from_model_input() {
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGMAAQAABQABDQottAAAAABJRU5ErkJggg==";
        let blocks = vec![
            rmcp::model::ContentBlock::text("desktop"),
            rmcp::model::ContentBlock::image(png, "image/png"),
        ];
        let (text, images) = crate::image_blocks::split_mcp_content(&blocks).expect("png block");
        assert_eq!(text, "desktop");
        assert!(!text.contains("omitted"), "got: {text}");
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime_type, "image/png");
        assert_eq!(images[0].data, png);
    }
}
