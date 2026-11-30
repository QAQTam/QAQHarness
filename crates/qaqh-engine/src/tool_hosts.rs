
use std::sync::Arc;

use crate::service::QaqhService;

pub(crate) struct SessionToolHosts {
    pub subagent: Arc<dyn qaqh_subagent::SubagentHost>,
    pub task: Arc<dyn qaqh_subagent::TaskBoardHost>,
    pub goal: Arc<dyn qaqh_subagent::goal::GoalHost>,
    pub gitx: Arc<dyn qaqh_gitx::GitxHost>,
    pub todo: Arc<dyn qaqh_tools::workspace::todo::TodoHost>,
}

impl SessionToolHosts {

    pub(crate) fn from_service(service: &QaqhService) -> Arc<Self> {
        Arc::new(Self {
            subagent: Arc::new(service.clone()),
            task: Arc::new(service.clone()),
            goal: Arc::new(service.clone()),
            gitx: Arc::new(service.clone()),
            todo: Arc::new(service.clone()),
        })
    }

    pub(crate) fn v2_tools(
        &self,
        is_child: bool,
        team_mode: bool,
    ) -> Vec<qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool> {
        let mut tools = qaqh_gitx::v2::v2_tools(Arc::clone(&self.gitx));

        let transport: Arc<dyn qaqh_mcp::GatewayTransport> =
            Arc::new(qaqh_mcp::ManagerTransport {
                manager: qaqh_mcp::manager_slot(),
            });
        tools.push(qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool::erase(
            qaqh_mcp::McpListTool::new(Arc::clone(&transport)),
        ));
        tools.push(qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool::erase(
            qaqh_mcp::McpCallTool::new(transport, qaqh_mcp::default_blob_store()),
        ));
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
                "spawn_subagent" | "send_message" | "wait_agent" | "list_agents" | "interrupt_agent"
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
        tools
    }
}
