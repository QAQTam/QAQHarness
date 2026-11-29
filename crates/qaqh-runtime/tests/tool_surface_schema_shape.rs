//! SDK v2 生产工具面形态验收（仅内置工具，子代理及 task/board 暂时不注册）。
//!
//! input schema 一律由 `Args` 类型生成：必须是 object，不得出现手写聚合
//! schema 残留的 oneOf/anyOf/allOf 与 `$defs`/`$schema` wire 税。
//! 使用与生产 agent 相同的注册入口，避免测试继续暴露已停用的子代理工具。
//!
//! v4.9 追加 Schema 洁癖闸（P4-0 守卫 ③）：
//! - description 与 parameters 零内部开发注释泄漏（ADR-/dsh/同律/legacy/
//!   in-repo/serde/journal）与零 Markdown 反引号引用；
//! - `parameters.description` 必须缺席（schemars 把 struct 级 `///` 投影成
//!   parameters 顶层 description，与外层 function.description 双份重复）；
//! - 单工具 description ≤ 280 字符（显式豁免表须标注理由）。

use qaqh_workspace::registration::build_tool_manager;

/// 与生产会话面一致的 stub 宿主：只服务于注册面 schema 断言，不触达执行。
struct NullSubagentHost;
impl qaqh_subagent::SubagentHost for NullSubagentHost {
    fn spawn_subagent<'a>(
        &'a self,
        _request: qaqh_subagent::SpawnSubagentRequest<'a>,
    ) -> qaqh_subagent::HostFuture<'a, Result<qaqh_subagent::SpawnedSubagent, String>> {
        Box::pin(async { Err("stub".to_string()) })
    }
    fn list_agents<'a>(
        &'a self,
        _caller_session_id: &'a str,
        _path_prefix: &'a str,
    ) -> qaqh_subagent::HostFuture<'a, Result<Vec<qaqh_subagent::ListedAgent>, String>> {
        Box::pin(async { Err("stub".to_string()) })
    }
    fn send_agent_message<'a>(
        &'a self,
        _request: qaqh_subagent::SendAgentMessageRequest<'a>,
    ) -> qaqh_subagent::HostFuture<'a, Result<qaqh_subagent::SentAgentMessage, String>> {
        Box::pin(async { Err("stub".to_string()) })
    }
    fn wait_agent<'a>(
        &'a self,
        _request: qaqh_subagent::WaitAgentRequest<'a>,
    ) -> qaqh_subagent::HostFuture<'a, Result<qaqh_subagent::WaitAgentOutcome, String>> {
        Box::pin(async { Err("stub".to_string()) })
    }
    fn interrupt_agent<'a>(
        &'a self,
        _request: qaqh_subagent::InterruptAgentRequest<'a>,
    ) -> qaqh_subagent::HostFuture<'a, Result<qaqh_subagent::InterruptedAgent, String>> {
        Box::pin(async { Err("stub".to_string()) })
    }
}

struct NullTaskBoardHost;
impl qaqh_subagent::TaskBoardHost for NullTaskBoardHost {
    fn task_create(
        &self,
        _r: qaqh_subagent::TaskCreateRequest<'_>,
    ) -> Result<qaqh_subagent::TaskBoardTask, String> {
        Err("stub".to_string())
    }
    fn task_claim(
        &self,
        _r: qaqh_subagent::TaskClaimRequest<'_>,
    ) -> Result<qaqh_subagent::TaskBoardTask, String> {
        Err("stub".to_string())
    }
    fn task_update(
        &self,
        _r: qaqh_subagent::TaskUpdateRequest<'_>,
    ) -> Result<qaqh_subagent::TaskBoardTask, String> {
        Err("stub".to_string())
    }
    fn task_close(
        &self,
        _r: qaqh_subagent::TaskCloseRequest<'_>,
    ) -> Result<qaqh_subagent::TaskBoardTask, String> {
        Err("stub".to_string())
    }
    fn task_list(
        &self,
        _r: qaqh_subagent::TaskListRequest<'_>,
    ) -> Result<qaqh_subagent::TaskListPage, String> {
        Err("stub".to_string())
    }
}

struct NullGoalHost;
impl qaqh_subagent::goal::GoalHost for NullGoalHost {
    fn create_goal(
        &self,
        _session_id: &str,
        _objective: &str,
        _token_budget: Option<u64>,
    ) -> Result<qaqh_subagent::goal::GoalView, String> {
        Err("stub".to_string())
    }
    fn update_goal_status(
        &self,
        _session_id: &str,
        _status: qaqh_core_vocab::GoalStatus,
    ) -> Result<qaqh_subagent::goal::GoalView, String> {
        Err("stub".to_string())
    }
    fn get_goal(&self, _session_id: &str) -> Result<Option<qaqh_subagent::goal::GoalView>, String> {
        Err("stub".to_string())
    }
}

struct NullGitxHost;
impl qaqh_gitx::GitxHost for NullGitxHost {
    fn source_workspace(&self, _session_id: &str) -> Option<std::path::PathBuf> {
        None
    }
}

/// 生产会话全量面：基础注册表 + 子代理五件 + 协作任务板 + worktree 五件 + MCP 双网关。
fn full_session_surface() -> Vec<qaqh_types::ToolDef> {
    // v4.9 P4-4：v2 权威面（v1 注册器已处决）——与 tool_hosts::v2_tools
    // 同词表：subagent 13 件 + gitx worktree 5 件 + MCP 冻结两件（disabled 槽位仅供 schema 投影）。
    let mut extras = qaqh_subagent::v2::v2_tools(
        std::sync::Arc::new(NullSubagentHost),
        std::sync::Arc::new(NullTaskBoardHost),
        std::sync::Arc::new(NullGoalHost),
    );
    extras.extend(qaqh_gitx::v2::v2_tools(std::sync::Arc::new(NullGitxHost)));
    let transport: std::sync::Arc<dyn qaqh_mcp::GatewayTransport> = std::sync::Arc::new(
        qaqh_mcp::ManagerTransport {
            manager: qaqh_mcp::manager_slot(),
        },
    );
    extras.push(qaqh_tool_core::v2::ErasedAsyncTool::erase(
        qaqh_mcp::McpListTool::new(std::sync::Arc::clone(&transport)),
    ));
    extras.push(qaqh_tool_core::v2::ErasedAsyncTool::erase(
        qaqh_mcp::McpCallTool::new(transport, qaqh_mcp::default_blob_store()),
    ));
    let surface = qaqh_workspace::registration::build_session_tool_surface(
        std::sync::Arc::new(qaqh_workspace::todo::MemoryTodoHost::default()),
        extras,
    );
    {
        let manager = surface
            .manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        manager.all_defs()
    }
}

#[test]
fn full_surface_schemas_are_object_shaped_without_composition_keys() {
    let make_defs = || {
        let manager = build_tool_manager(std::sync::Arc::new(
            qaqh_workspace::todo::MemoryTodoHost::default(),
        ));
        manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .all_defs()
    };
    let defs = make_defs();
    let builtin_names: Vec<_> = make_defs()
        .into_iter()
        .map(|def| def.function.name)
        .collect();
    let names: Vec<_> = defs.iter().map(|def| def.function.name.clone()).collect();
    assert_eq!(names, builtin_names, "production must expose only builtins");
    for def in &defs {
        let name = def.function.name.as_str();
        let schema = &def.function.parameters;
        assert!(
            schema.is_object(),
            "{name}: input_schema must be a JSON object"
        );
        assert_eq!(schema["type"], "object", "{name}: input_schema type");
        let serialized = schema.to_string();
        for key in ["oneOf", "anyOf", "allOf", "$ref", "$defs", "$schema"] {
            assert!(
                !serialized.contains(key),
                "{name}: composition/wire-tax key {key} leaked into generated schema"
            );
        }
    }
    let exec_shell = &defs
        .iter()
        .find(|def| def.function.name == "exec_command")
        .expect("exec_command tool must exist")
        .function
        .parameters["properties"]["shell"];
    assert_eq!(exec_shell["type"], "string", "{exec_shell}");
    let shell_enum = exec_shell["enum"]
        .as_array()
        .expect("exec_command.shell must keep string enum list");
    assert!(
        shell_enum.iter().all(|item| item.is_string()),
        "exec_command.shell enum must not contain null: {exec_shell}"
    );
}

#[test]
fn base_registry_omits_subagent_and_collaboration_tools() {
    // 基础注册表（无外部注册器）不含子代理/协作工具；生产会话面经
    // registry::spawn::SESSION_TOOL_REGISTRARS 注入，另有单元测试守门。
    let manager = build_tool_manager(std::sync::Arc::new(
        qaqh_workspace::todo::MemoryTodoHost::default(),
    ));
    let manager = manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let defs = manager.all_defs();
    for name in [
        "spawn_subagent",
        "list_agents",
        "send_message",
        "followup_task",
        "steer_agent",
        "interject_agent",
        "wait_agent",
        "interrupt_agent",
        "task_create",
        "task_claim",
        "task_update",
        "task_close",
        "task_list",
        "board_channel_create",
        "board_thread_create",
        "board_post",
        "board_subscribe",
        "board_list",
    ] {
        assert!(
            manager.lookup(name).is_none(),
            "{name} must not be callable"
        );
        assert!(
            defs.iter().all(|def| def.function.name != name),
            "{name} must not be advertised"
        );
        assert!(
            manager
                .search_tools(name, 100)
                .iter()
                .all(|hit| hit.name != name),
            "{name} must not be discoverable through tool_search"
        );
    }
    for name in [
        "read",
        "exec_command",
        "tool_search",
        "todo_write",
        "todo_update",
    ] {
        assert!(
            manager.lookup(name).is_some(),
            "{name} must remain available"
        );
    }
}

/// P4-0 守卫 ③：Schema 洁癖闸（description + parameters 双面扫描）。
#[test]
fn schema_descriptions_are_clean_and_telegraphic() {
    const FORBIDDEN: [&str; 8] = [
        "ADR-", "dsh", "同律", "legacy", "in-repo", "serde", "journal", "[`",
    ];
    // 豁免表：结构复杂、必须完整展开参数语义的工具。理由必须真实成立。
    const LENGTH_EXEMPT: [(&str, &str); 3] = [
        ("apply_patch", "patch 格式六条规则必须随工具声明，无法拆薄"),
        ("handoff", "交接契约（占用页脚/终止语义）必须整段在场"),
        ("visualize", "fragment 契约与主题/桥接约束需要完整展开"),
    ];
    let defs = full_session_surface();
    assert!(
        defs.iter()
            .any(|def| def.function.name == "spawn_subagent"),
        "guard must cover the session-registered agent surface"
    );
    assert!(
        defs.iter().any(|def| def.function.name == "task_create"),
        "guard must cover the collaboration surface"
    );
    let mut violations: Vec<String> = Vec::new();
    for def in &defs {
        let name = def.function.name.as_str();
        let description = def.function.description.as_str();
        let parameters = def.function.parameters.to_string();
        for token in FORBIDDEN {
            if description.contains(token) {
                violations.push(format!(
                    "{name}: function.description leaks '{token}' — move it into a // comment"
                ));
            }
            if parameters.contains(token) {
                violations.push(format!(
                    "{name}: parameters leak '{token}' — move it into a // comment"
                ));
            }
        }
        if def.function.parameters.get("description").is_some() {
            violations.push(format!(
                "{name}: parameters.description duplicates function.description \
                 (remove the struct-level /// doc)"
            ));
        }
        let chars = description.chars().count();
        if chars > 280 && !LENGTH_EXEMPT.iter().any(|(tool, _)| *tool == name) {
            violations.push(format!(
                "{name}: description is {chars} chars (budget 280); trim it or add \
                 a reasoned exemption entry"
            ));
        }
    }
    assert!(
        violations.is_empty(),
        "schema cleanliness violations ({}):\n  - {}",
        violations.len(),
        violations.join("\n  - ")
    );
}
