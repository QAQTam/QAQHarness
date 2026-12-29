
use qaqh_engine::tool_registration::build_tool_manager;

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
        _status: qaqh_protocol::GoalStatus,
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

fn full_session_surface() -> Vec<qaqh_tool_core::ToolDef> {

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
        qaqh_mcp::McpCallTool::new(
            transport,
            std::sync::Arc::new(qaqh_tool_core::v2::InMemoryBlobStore::default()),
        ),
    ));
    let surface = qaqh_engine::tool_registration::build_session_tool_surface(
        std::sync::Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default()),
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
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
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
        assert!(
            schema.get("title").is_none(),
            "{name}: wire-tax root title leaked into generated schema"
        );
    }
    let exec_props = defs
        .iter()
        .find(|def| def.function.name == "exec_command")
        .expect("exec_command tool must exist")
        .function
        .parameters["properties"]
        .as_object()
        .expect("exec_command properties must be an object");
    assert_eq!(
        exec_props.len(),
        5,
        "exec_command must stay slim (cmd/workdir/timeout_ms/escalate_reason/description): {exec_props:?}"
    );
    for retired in [
        "shell",
        "login",
        "tty",
        "yield_time_ms",
        "max_output_chars",
        "with_escalated_permissions",
        "justification",
        "brief",
    ] {
        assert!(
            !exec_props.contains_key(retired),
            "retired knob {retired} leaked into exec_command schema"
        );
    }
    let grep_props = defs
        .iter()
        .find(|def| def.function.name == "grep")
        .expect("grep tool must exist")
        .function
        .parameters["properties"]
        .as_object()
        .expect("grep properties must be an object");
    assert_eq!(
        grep_props.len(),
        6,
        "grep must stay slim (pattern/path/glob/context/files_only/description): {grep_props:?}"
    );
    for retired in [
        "paths",
        "case_sensitive",
        "context_before",
        "context_after",
        "max_results",
        "brief",
    ] {
        assert!(
            !grep_props.contains_key(retired),
            "retired knob {retired} leaked into grep schema"
        );
    }
}

#[test]
fn base_registry_omits_subagent_and_collaboration_tools() {

    let manager = build_tool_manager(std::sync::Arc::new(
        qaqh_tools::workspace::todo::MemoryTodoHost::default(),
    ));
    let manager = manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let defs = manager.all_defs();
    for name in [
        "spawn_teammate",
        "list_teammates",
        "send_message",
        "followup_task",
        "steer_agent",
        "interject_agent",
        "wait_teammate",
        "interrupt_teammate",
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
            "{name} must not be discoverable through tool_load"
        );
    }
    for name in [
        "read",
        "exec_command",
        "tool_load",
        "todo_write",
        "todo_update",
    ] {
        assert!(
            manager.lookup(name).is_some(),
            "{name} must remain available"
        );
    }
}

#[test]
fn schema_descriptions_are_clean_and_telegraphic() {
    const FORBIDDEN: [&str; 8] = [
        "ADR-", "dsh", "同律", "legacy", "in-repo", "serde", "journal", "[`",
    ];

    const LENGTH_EXEMPT: [(&str, &str); 2] = [
        ("apply_patch", "patch 格式六条规则必须随工具声明，无法拆薄"),
        ("handoff", "交接契约（占用页脚/终止语义）必须整段在场"),
    ];
    let defs = full_session_surface();
    assert!(
        defs.iter()
            .any(|def| def.function.name == "spawn_teammate"),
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

#[tokio::test]
async fn tool_load_catalog_is_compact_and_does_not_promote_surface() {
    use std::sync::Arc;
    use qaqh_tool_core::tool_api::{CancellationToken, SandboxMode, SandboxSpec, ToolCallSource};
    use qaqh_tool_core::v2::{ErasedAsyncTool, ToolArtifact};
    use qaqh_tool_core::ToolCallContext;
    use qaqh_tools::workspace::todo::MemoryTodoHost;
    use qaqh_tools::workspace::v2::ToolLoadToolV2;

    let manager = build_tool_manager(Arc::new(MemoryTodoHost::default()));
    manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .apply_standard_direct();
    let ctx = Arc::new(ToolCallContext {
        call_id: "c1".to_owned(),
        session_id: "s1".to_owned(),
        workspace_root: std::env::temp_dir(),
        permission_level: qaqh_tool_core::permission::PermissionLevel::WorkspaceWrite,
        sandbox: SandboxMode::Main,
        sandbox_spec: SandboxSpec::workspace_write(std::env::temp_dir()),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: std::time::Duration::from_secs(5),
        cancellation: CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: ToolCallSource::Model,
    });
    let tool = ErasedAsyncTool::erase(ToolLoadToolV2 {
        manager: Arc::downgrade(&manager),
    });
    let artifact = tool
        .run(ctx.clone(), &serde_json::json!({ "query": "*" }))
        .expect("decode ok")
        .await
        .expect("run ok");
    let ToolArtifact::ControlAck { tool: name, message } = artifact else {
        panic!("tool_load must produce ControlAck");
    };
    assert_eq!(name, "tool_load");
    let catalog: serde_json::Value = serde_json::from_str(&message).expect("json");
    assert_eq!(catalog["catalog_only"], true);
    assert_eq!(catalog["loaded"], serde_json::json!([]));
    assert!(
        !message.contains("\"parameters\""),
        "tool_load must not bloat context with raw parameter schemas"
    );

    let artifact = tool
        .run(ctx, &serde_json::json!({ "names": ["copy_range"] }))
        .expect("decode ok")
        .await
        .expect("run ok");
    let ToolArtifact::ControlAck { tool: name, message } = artifact else {
        panic!("tool_load must produce ControlAck");
    };
    assert_eq!(name, "tool_load");
    let loaded: serde_json::Value = serde_json::from_str(&message).expect("json");
    assert_eq!(loaded["catalog_only"], false);
    assert_eq!(loaded["loaded"], serde_json::json!(["copy_range"]));
    assert!(!message.contains("\"parameters\""));
    let defs = manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .filtered_defs();
    assert!(
        defs.iter().any(|d| d.function.name == "read_image"),
        "read_image must be directly exposed in standard mode"
    );
    assert!(
        !defs.iter().any(|d| d.function.name == "copy_range"),
        "tool_load must not mutate frozen direct defs; AppendTools projects at request time"
    );
}
