
use std::sync::Arc;

use crate::service::QaqhService;

#[cfg(feature = "mcp")]
fn artifact_blob_store() -> Arc<qaqh_tool_core::v2::DiskArtifactBlobStore> {
    Arc::new(qaqh_tool_core::v2::DiskArtifactBlobStore::new(
        qaqh_config_schema::platform::data_dir().join("artifacts"),
    ))
}

struct LocalWebOutputSink;

impl qaqh_tool_web::WebOutputSink for LocalWebOutputSink {
    fn persist(
        &self,
        ctx: &qaqh_tool_core::ToolCallContext,
        target: &std::path::Path,
        output: &str,
        readable: &str,
    ) -> std::io::Result<()> {
        let target_str = target.to_string_lossy();
        let before = std::fs::read_to_string(target).ok();
        let write_res = if let Err(guard) =
            qaqh_tools::file::file_shared::ensure_writable_regular_target(&target_str)
        {
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                guard.message(),
            ))
        } else {
            qaqh_tools::file::file_shared::atomic_write(&target_str, readable)
        };
        match write_res {
            Ok(()) => {
                qaqh_tools::workspace::journal::record_change(
                    &ctx.session_id,
                    "",
                    "web_fetch",
                    output,
                    "overwrite",
                    before.as_deref(),
                    Some(readable),
                    "ok",
                );
                Ok(())
            }
            Err(err) => {
                qaqh_tools::workspace::journal::record_change(
                    &ctx.session_id,
                    "",
                    "web_fetch",
                    output,
                    "overwrite",
                    before.as_deref(),
                    None,
                    "error",
                );
                Err(err)
            }
        }
    }
}

pub(crate) struct SessionToolHosts {
    pub subagent: Arc<dyn qaqh_subagent::SubagentHost>,
    pub task: Arc<dyn qaqh_subagent::TaskBoardHost>,
    pub goal: Arc<dyn qaqh_subagent::goal::GoalHost>,
    #[cfg(feature = "gitx")]
    pub gitx: Arc<dyn qaqh_gitx::GitxHost>,
    pub todo: Arc<dyn qaqh_tools::workspace::todo::TodoHost>,
}

impl SessionToolHosts {

    pub(crate) fn from_service(service: &QaqhService) -> Arc<Self> {
        Arc::new(Self {
            subagent: Arc::new(service.clone()),
            task: Arc::new(service.clone()),
            goal: Arc::new(service.clone()),
            #[cfg(feature = "gitx")]
            gitx: Arc::new(service.clone()),
            todo: Arc::new(service.clone()),
        })
    }

    pub(crate) fn v2_tools(
        &self,
        is_child: bool,
        team_mode: bool,
    ) -> Vec<qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool> {
        #[cfg(feature = "gitx")]
        let mut tools = qaqh_gitx::v2::v2_tools(Arc::clone(&self.gitx));
        #[cfg(not(feature = "gitx"))]
        let mut tools: Vec<qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool> = Vec::new();

        #[cfg(feature = "mcp")]
        {
            let manager = qaqh_mcp::manager_slot();
            let mcp_cfg = manager.config();
            if mcp_cfg.effective_enabled() && mcp_cfg.any_server_enabled() {
                let transport: Arc<dyn qaqh_mcp::GatewayTransport> =
                    Arc::new(qaqh_mcp::ManagerTransport { manager });
                tools.push(qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool::erase(
                    qaqh_mcp::McpListTool::new(Arc::clone(&transport)),
                ));
                tools.push(qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool::erase(
                    qaqh_mcp::McpCallTool::new(transport, artifact_blob_store()),
                ));
            }
        }
        #[cfg(feature = "local-fs")]
        {
            let mut subagent = qaqh_subagent::v2::v2_tools(
                Arc::clone(&self.subagent),
                Arc::clone(&self.task),
                Arc::clone(&self.goal),
            );
            let keep = |name: &str| -> bool {
                let is_task = name.starts_with("task_");
                let is_goal = name.starts_with("create_goal")
                    || name.starts_with("update_goal")
                    || name.starts_with("get_goal");
                let is_agent = matches!(
                    name,
                    "spawn_teammate"
                        | "send_message"
                        | "wait_teammate"
                        | "list_teammates"
                        | "interrupt_teammate"
                );
                if is_task {
                    team_mode
                } else if is_goal {
                    !is_child
                } else if is_agent {
                    !is_child || !team_mode
                } else {
                    false
                }
            };
            subagent.retain(|tool| keep(tool.spec().name.as_str()));
            tools.extend(subagent);
        }
        #[cfg(not(feature = "local-fs"))]
        {
            let _ = (is_child, team_mode);
        }
        tools.push(qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool::erase(
            qaqh_tool_web::WebFetchTool::new(Arc::new(LocalWebOutputSink)),
        ));
        tools.push(qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool::erase(
            qaqh_tool_web::SearchTool,
        ));
        #[cfg(feature = "explore")]
        tools.push(qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool::erase(
            qaqh_tool_explore::ExploreTool,
        ));
        #[cfg(feature = "ptc")]
        tools.push(qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool::erase(
            qaqh_tool_ptc::RunCodeTool,
        ));
        tools
    }
}

#[cfg(all(test, feature = "mcp"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn production_mcp_artifact_store_is_disk_backed_and_holds_no_heap_bytes() {
        let store = artifact_blob_store();
        assert_eq!(store.resident_bytes(), 0);
        assert!(
            store.root().ends_with("artifacts"),
            "production artifact store must be content-addressed on disk: {}",
            store.root().display()
        );
        let blobs: Arc<dyn qaqh_tool_core::v2::ArtifactBlobStore> = store;
        let _tool = qaqh_mcp::McpCallTool::new(
            Arc::new(qaqh_mcp::ManagerTransport {
                manager: qaqh_mcp::manager_slot(),
            }),
            blobs,
        );
    }
}
