//! `SessionToolHosts`——会话工具面的宿主束（v4.5 P2-1b）。
//!
//! 取代此前的 5 个进程级 `OnceLock` 动态宿主反向槽
//! （SubagentHost / TaskBoardHost / GoalHost / GitxHost / TodoHost）：
//! `QaqhService::init` 在自身构造完成后把同一 `QaqhService` 的多态视图
//! 打包成一份不可变宿主束注入 `AgentRegistry`，`spawn_session_inprocess`
//! 在**注册期**把宿主经闭包构造器交给工具实例。同进程可并存多套宿主束
//! （不同 service/测试实例），互不串台——反证见
//! `crates/qaqh-subagent/src/host_isolation_tests.rs` 与
//! `crates/qaqh-gitx/tests/host_isolation.rs`。

use std::sync::Arc;

use crate::service::QaqhService;

pub(crate) struct SessionToolHosts {
    pub subagent: Arc<dyn qaqh_subagent::SubagentHost>,
    pub task: Arc<dyn qaqh_subagent::TaskBoardHost>,
    pub goal: Arc<dyn qaqh_subagent::goal::GoalHost>,
    pub gitx: Arc<dyn qaqh_gitx::GitxHost>,
    pub todo: Arc<dyn qaqh_workspace::todo::TodoHost>,
}

impl SessionToolHosts {
    /// 由 service 值装配（`QaqhService: Clone` 是 Arc 野心的浅拷贝，
    /// 与旧 daemon 装配 `Arc::new(service.clone())` 五个宿主同源同律）。
    pub(crate) fn from_service(service: &QaqhService) -> Arc<Self> {
        Arc::new(Self {
            subagent: Arc::new(service.clone()),
            task: Arc::new(service.clone()),
            goal: Arc::new(service.clone()),
            gitx: Arc::new(service.clone()),
            todo: Arc::new(service.clone()),
        })
    }

    /// v4.9 P4-3：按同一会话画像产出 v2 工具面（与 `registrars` 词表逐条对应）。
    ///
    /// - agent 五件：根恒有；子仅在非 team 时有；
    /// - task 五件：team_mode；
    /// - worktree 五件：所有会话；
    /// - goal 三件：仅根会话。
    pub(crate) fn v2_tools(
        &self,
        is_child: bool,
        team_mode: bool,
    ) -> Vec<qaqh_workspace::tool_core_v2::ErasedAsyncTool> {
        let mut tools = qaqh_gitx::v2::v2_tools(Arc::clone(&self.gitx));
        // MCP 冻结面（v4.9 P4-4 补 P4-2 缺口；ADR-0049 决策五：动态 MCP 层
        // 不再投影，`mcp_list`/`mcp_call` 两件冻结在面内，根/子同律与 gitx
        // 同构）。`[mcp].enabled=false` 的 Fail-Closed 由连接层闸承担
        //（`get_or_connect` → `mcp_disabled`），面本身保持静态——不再有
        // 回合边界投影与动态注册。
        let transport: Arc<dyn qaqh_mcp::GatewayTransport> =
            Arc::new(qaqh_mcp::ManagerTransport {
                manager: qaqh_mcp::manager_slot(),
            });
        tools.push(qaqh_workspace::tool_core_v2::ErasedAsyncTool::erase(
            qaqh_mcp::McpListTool::new(Arc::clone(&transport)),
        ));
        tools.push(qaqh_workspace::tool_core_v2::ErasedAsyncTool::erase(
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
