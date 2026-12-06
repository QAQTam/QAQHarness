
use super::*;

struct StubHost;
impl SubagentHost for StubHost {
    fn spawn_subagent<'a>(
        &'a self,
        _request: SpawnSubagentRequest<'a>,
    ) -> HostFuture<'a, Result<SpawnedSubagent, String>> {
        Box::pin(async move { Err("stub".to_string()) })
    }
    fn list_agents<'a>(
        &'a self,
        _caller_session_id: &'a str,
    ) -> HostFuture<'a, Result<Vec<ListedAgent>, String>> {
        Box::pin(async move { Err("stub".to_string()) })
    }
    fn send_agent_message<'a>(
        &'a self,
        _request: SendAgentMessageRequest<'a>,
    ) -> HostFuture<'a, Result<SentAgentMessage, String>> {
        Box::pin(async move { Err("stub".to_string()) })
    }
    fn wait_agent<'a>(
        &'a self,
        _request: WaitAgentRequest<'a>,
    ) -> HostFuture<'a, Result<WaitAgentOutcome, String>> {
        Box::pin(async move { Err("stub".to_string()) })
    }
    fn interrupt_agent<'a>(
        &'a self,
        _request: InterruptAgentRequest<'a>,
    ) -> HostFuture<'a, Result<InterruptedAgent, String>> {
        Box::pin(async move { Err("stub".to_string()) })
    }
}

fn stub_subagent_host() -> Arc<dyn SubagentHost> {
    Arc::new(StubHost)
}

struct StubTaskHost;
impl TaskBoardHost for StubTaskHost {
    fn task_create(&self, _r: TaskCreateRequest<'_>) -> Result<TaskBoardTask, String> {
        Err("stub".to_string())
    }
    fn task_claim(&self, _r: TaskClaimRequest<'_>) -> Result<TaskBoardTask, String> {
        Err("stub".to_string())
    }
    fn task_update(&self, _r: TaskUpdateRequest<'_>) -> Result<TaskBoardTask, String> {
        Err("stub".to_string())
    }
    fn task_close(&self, _r: TaskCloseRequest<'_>) -> Result<TaskBoardTask, String> {
        Err("stub".to_string())
    }
    fn task_list(&self, _r: TaskListRequest<'_>) -> Result<TaskListPage, String> {
        Err("stub".to_string())
    }
}

#[test]
fn spawn_subagent_schema_never_accepts_api_keys() {

    let handler = qaqh_tool_core::tool_api::schema::schema_of::<SpawnSubagentArgs>();
    let properties = handler["properties"]
        .as_object()
        .expect("tool properties should be an object");

    assert!(!properties.contains_key("api_key"));
    assert!(!handler.to_string().contains("--api-key"));
}

#[test]
fn list_agents_schema_takes_no_arguments() {
    let handler = qaqh_tool_core::tool_api::schema::schema_of::<ListAgentsArgs>();
    assert_eq!(handler["type"], "object");
    assert!(
        handler
            .get("properties")
            .and_then(|value| value.as_object())
            .is_none_or(|properties| properties.is_empty()),
        "队友列表无参数: {handler}"
    );
}

#[test]
fn agent_message_tools_are_registered_with_required_fields() {
    let handler = qaqh_tool_core::tool_api::schema::schema_of::<AgentMessageArgs>();
    let properties = handler["properties"].as_object().expect("properties");
    assert!(properties.contains_key("to"));
    assert!(properties.contains_key("message"));
    assert_eq!(handler["required"].as_array().map(Vec::len), Some(2));
}

#[test]
fn wait_agent_schema_requires_targets_and_optional_timeout() {

    let handler = qaqh_tool_core::tool_api::schema::schema_of::<WaitAgentArgs>();
    assert!(
        handler["properties"]
            .as_object()
            .expect("properties")
            .contains_key("timeout_ms")
    );

    let required = handler["required"]
        .as_array()
        .expect("targets must be a required param");
    assert_eq!(required.len(), 1);
    assert_eq!(required[0], "targets");
}

#[test]
fn interrupt_agent_schema_requires_target() {
    let handler = qaqh_tool_core::tool_api::schema::schema_of::<InterruptAgentArgs>();
    assert!(
        handler["properties"]
            .as_object()
            .expect("properties")
            .contains_key("target")
    );
    assert_eq!(handler["required"].as_array().map(Vec::len), Some(1));
}

#[test]
fn task_tools_have_closed_schemas() {

    let closed = |schema: &serde_json::Value| {
        assert_eq!(
            schema["additionalProperties"],
            serde_json::json!(false),
            "task tools must reject unknown fields"
        );
    };
    closed(&qaqh_tool_core::tool_api::schema::schema_of::<crate::task_tools::TaskCreateArgs>());
    closed(&qaqh_tool_core::tool_api::schema::schema_of::<crate::task_tools::TaskClaimArgs>());
    closed(&qaqh_tool_core::tool_api::schema::schema_of::<crate::task_tools::TaskUpdateArgs>());
    closed(&qaqh_tool_core::tool_api::schema::schema_of::<crate::task_tools::TaskCloseArgs>());
    closed(&qaqh_tool_core::tool_api::schema::schema_of::<crate::task_tools::TaskListArgs>());
}

#[test]
fn spawn_subagent_schema_exposes_only_the_llm_facing_params() {

    let handler = qaqh_tool_core::tool_api::schema::schema_of::<SpawnSubagentArgs>();
    let properties = handler["properties"]
        .as_object()
        .expect("tool properties should be an object");

    let expected: Vec<&str> = vec!["task_description", "agent_name", "context", "mode"];
    assert_eq!(properties.len(), expected.len());
    for key in expected {
        assert!(properties.contains_key(key), "missing {key}");
    }
    for legacy in [
        "system_prompt",
        "tools",
        "model",
        "base_url",
        "max_tokens",
        "name",
        "task",
    ] {
        assert!(
            !properties.contains_key(legacy),
            "{legacy} must not be exposed"
        );
    }
    assert_eq!(
        handler["required"][0], "task_description",
        "task_description must be the only required param"
    );
}

#[test]
fn task_builder_injects_identity_and_wraps_context() {

    let bare = build_subagent_task("do the thing", "", false);
    assert!(bare.contains("[SYSTEM]"));
    assert!(bare.contains(SUBAGENT_IDENTITY_PROMPT));
    assert!(bare.contains("[TASK]\ndo the thing"));
    assert!(!bare.contains("[CONTEXT]"));
    assert!(bare.contains("you do not see the parent conversation"));

    let with_ctx =
        build_subagent_task("review the diff", "repo at F:\\proj\nbranch main", false);
    assert!(with_ctx.contains(
        "<main_subagent_message>\nrepo at F:\\proj\nbranch main\n</main_subagent_message>"
    ));
    assert!(with_ctx.contains("[TASK]\nreview the diff"));

    assert!(with_ctx.find("[SYSTEM]").unwrap() < with_ctx.find("[TASK]").unwrap());

    let forked = build_subagent_task("continue", "", true);
    assert!(forked.contains("completed turns are seeded into your context"));
    assert!(forked.contains("do not see the parent's current in-flight turn"));
}

#[test]
fn typed_output_model_and_display_share_the_same_payload() {
    let output = SpawnSubagentOutput {
        session_id: "0198f1a0-0000-7000-8000-000000000003".to_string(),
        name: "review_code".to_string(),
        content: "Colleague 'review_code' spawned (session 0198f1a0); task delivered."
            .to_string(),
        task_text: "[TASK]\nreview".to_string(),
    };
    let model = serde_json::to_string(&output)
        .expect("subagent output must serialize");
    assert!(
        !model.contains("process_id"),
        "subagent must not expose an exec process handle: {model}"
    );

    let parsed: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&model).expect("spawn output model block must be valid JSON");
    assert_eq!(
        parsed.len(),
        3,
        "spawn output model JSON must carry exactly three keys: {model}"
    );
    for key in ["session_id", "name", "content"] {
        assert!(parsed.contains_key(key), "missing {key}: {model}");
    }
    assert!(model.contains("\"session_id\":\"0198f1a0"));
    assert!(
        !model.contains("child_session_id")
            && !model.contains("timeis")
            && !model.contains("agent_path"),
        "内部身份/信封遗留/path 词汇不得出现在模型面: {model}"
    );
}

#[tokio::test]
async fn missing_task_keeps_the_legacy_error_code() {
    let ctx = ToolCallContext {
        call_id: "call-subagent".to_string(),
        session_id: "parent-seed".to_string(),
        workspace_root: std::path::PathBuf::from("/tmp/workspace"),
        permission_level: qaqh_tools::workspace::permission::PermissionLevel::SkipPermissions,
        sandbox: qaqh_tool_core::tool_api::SandboxMode::Main,
        sandbox_spec: qaqh_tool_core::tool_api::SandboxSpec::workspace_write(
            std::path::PathBuf::from("/tmp/workspace"),
        ),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(180),
        cancellation: qaqh_tool_core::tool_api::CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: qaqh_tool_core::tool_api::ToolCallSource::Model,
    };
    let error = SpawnSubagentTool { host: stub_subagent_host() }
        .execute(
            &ctx,
            SpawnSubagentArgs {
                task_description: "   ".to_string(),
                agent_name: None,
                context: None,
                mode: None,
            },
        )
        .await
        .expect_err("empty task must fail before host lookup");
    match error {
        ToolExecutionError::Recoverable(error) => {
            assert_eq!(error.code.as_str(), "missing_task");
        }
        ToolExecutionError::Fatal(error) => {
            panic!(
                "missing task must be recoverable, got fatal: {}",
                error.message
            )
        }
    }
}

fn listed_agent(name: &str, member: &str, answer: Option<&str>) -> ListedAgent {
    ListedAgent {
        team_id: "team-1".to_string(),
        member_id: member.to_string(),
        name: name.to_string(),
        role: None,
        interaction_policy: "interactive".to_string(),
        head_session_id: member.to_string(),
        reply_to_member_id: Some("m-lead".to_string()),
        status: ListedAgentStatus::Completed,
        residency: ListedAgentResidency::Unloaded,
        created_at_ms: 0,
        outcome: answer.map(|answer| AgentOutcome {
            answer: Some(answer.to_string()),
            exit_code: 0,
        }),
    }
}

#[test]
fn wait_targets_resolve_by_name_or_head_and_carry_the_outcome() {
    let listed = vec![
        listed_agent("review", "child-a", Some("done")),
        listed_agent("explore", "child-b", None),
    ];

    let by_path = wait_targets_from_listing(&listed, &["review".to_string()]);
    assert_eq!(by_path.len(), 1);
    assert_eq!(by_path[0].name, "review");
    assert_eq!(by_path[0].status, ListedAgentStatus::Completed);
    assert_eq!(
        by_path[0]
            .outcome
            .as_ref()
            .and_then(|outcome| outcome.answer.as_deref()),
        Some("done")
    );

    let by_id = wait_targets_from_listing(
        &listed,
        &["child-b".to_string(), "missing".to_string()],
    );
    assert_eq!(by_id.len(), 1, "未知目标被忽略");
    assert_eq!(by_id[0].name, "explore");
    assert!(by_id[0].outcome.is_none(), "未结束的目标没有终态摘要");
}

fn board_task(task_id: &str, state: &str, scopes: &[&str], deps: &[&str]) -> TaskBoardTask {
    TaskBoardTask {
        task_id: task_id.to_string(),
        title: String::new(),
        state: state.to_string(),
        owner: None,
        created_by: "m-lead".to_string(),
        claim_epoch: 0,
        depends_on: deps.iter().map(|dep| dep.to_string()).collect(),
        artifacts: Vec::new(),
        acceptance: Vec::new(),
        write_scopes: scopes.iter().map(|scope| scope.to_string()).collect(),
        ready: false,
        write_scope_warnings: Vec::new(),
        result_ref: None,
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

#[test]
fn write_scope_normalization_is_lenient_but_rejects_garbage() {
    assert_eq!(
        normalize_write_scope("./src/api\\v2/").unwrap(),
        "src/api/v2",
        "反斜杠归一 + ./ 剥除 + 尾斜杠剥除"
    );
    assert_eq!(normalize_write_scope("/abs/path").unwrap(), "abs/path");
    assert!(normalize_write_scope("").is_err());
    assert!(normalize_write_scope("  . ").is_err());
    assert!(normalize_write_scope(&"x".repeat(257)).is_err());
}

#[test]
fn task_readiness_requires_open_and_all_deps_terminal() {
    let done = board_task("dep-1", "completed", &[], &[]);
    let wip = board_task("dep-2", "claimed", &[], &[]);
    let _missing = board_task("dep-3", "open", &[], &[]);
    let index = std::collections::HashMap::from([
        ("dep-1".to_string(), &done),
        ("dep-2".to_string(), &wip),
    ]);

    let ready = board_task("t", "open", &[], &["dep-1"]);
    assert!(task_is_ready(&ready, &index));

    let blocked = board_task("t", "open", &[], &["dep-2"]);
    assert!(!task_is_ready(&blocked, &index), "未完成依赖阻塞就绪");

    let dangling = board_task("t", "open", &[], &["dep-3"]);
    assert!(!task_is_ready(&dangling, &index), "依赖缺失 fail-closed");

    let claimed = board_task("t", "claimed", &[], &[]);
    assert!(!task_is_ready(&claimed, &index), "claimed 不是 ready");
}

#[test]
fn scope_warnings_flag_only_claimed_overlaps_and_respect_prefix_boundary() {
    let claimed_a = board_task("a", "claimed", &["src"], &[]);
    let claimed_b = board_task("b", "claimed", &["src/api"], &[]);
    let claimed_far = board_task("c", "claimed", &["src2"], &[]);
    let open_task = board_task("d", "open", &["src/tests"], &[]);
    let board = vec![&claimed_a, &claimed_b, &claimed_far, &open_task];

    let warnings = write_scope_warnings(&claimed_a, &board);
    assert_eq!(
        warnings,
        vec!["write scope \"src\" overlaps claimed task b"],
        "真前缀相交才警告;src2 不算(src 边界),open 任务不作为冲突方"
    );
    assert!(write_scope_warnings(&claimed_far, &board).is_empty());

    assert_eq!(
        write_scope_warnings(&open_task, &board),
        vec!["write scope \"src/tests\" overlaps claimed task a"]
    );
}

struct DeliverySpyHost {
    deliveries: std::sync::Mutex<Vec<InterAgentDelivery>>,
    spawn_names: std::sync::Mutex<Vec<String>>,
    children: std::sync::Mutex<Vec<ListedAgent>>,
}

impl DeliverySpyHost {
    fn with_children(children: Vec<ListedAgent>) -> Arc<Self> {
        Arc::new(Self {
            deliveries: std::sync::Mutex::new(Vec::new()),
            spawn_names: std::sync::Mutex::new(Vec::new()),
            children: std::sync::Mutex::new(children),
        })
    }

    fn child_listing(member_id: &str, name: &str) -> ListedAgent {
        ListedAgent {
            team_id: "root-1".to_string(),
            member_id: member_id.to_string(),
            name: name.to_string(),
            role: None,
            interaction_policy: "interactive".to_string(),
            head_session_id: member_id.to_string(),
            reply_to_member_id: Some("root-1".to_string()),
            status: ListedAgentStatus::Running,
            residency: ListedAgentResidency::Loaded,
            created_at_ms: 0,
            outcome: None,
        }
    }
}

impl SubagentHost for DeliverySpyHost {
    fn spawn_subagent<'a>(
        &'a self,
        request: SpawnSubagentRequest<'a>,
    ) -> HostFuture<'a, Result<SpawnedSubagent, String>> {
        Box::pin(async move {
            let name = request.requested_name.to_string();
            self.spawn_names
                .lock()
                .expect("spawn names")
                .push(name.clone());
            self.children
                .lock()
                .expect("children")
                .push(Self::child_listing(&format!("child-{name}"), &name));
            Ok(SpawnedSubagent {
                child_session_id: format!("child-{name}"),
                team_id: "root-1".to_string(),
                member_id: format!("child-{name}"),
                name,
            })
        })
    }

    fn list_agents<'a>(
        &'a self,
        _caller_session_id: &'a str,
    ) -> HostFuture<'a, Result<Vec<ListedAgent>, String>> {
        Box::pin(async move { Ok(self.children.lock().expect("children").clone()) })
    }

    fn send_agent_message<'a>(
        &'a self,
        request: SendAgentMessageRequest<'a>,
    ) -> HostFuture<'a, Result<SentAgentMessage, String>> {
        Box::pin(async move {
            self.deliveries
                .lock()
                .expect("deliveries")
                .push(request.delivery);
            Ok(SentAgentMessage {
                message_id: "msg-1".to_string(),
                recipient: request.target.to_string(),
                delivery: request.delivery,
            })
        })
    }

    fn wait_agent<'a>(
        &'a self,
        _request: WaitAgentRequest<'a>,
    ) -> HostFuture<'a, Result<WaitAgentOutcome, String>> {
        Box::pin(async move { Err("stub".to_string()) })
    }

    fn interrupt_agent<'a>(
        &'a self,
        _request: InterruptAgentRequest<'a>,
    ) -> HostFuture<'a, Result<InterruptedAgent, String>> {
        Box::pin(async move { Err("stub".to_string()) })
    }
}

fn collab_ctx(session: &str) -> ToolCallContext {
    ToolCallContext {
        call_id: "call-collab".to_string(),
        session_id: session.to_string(),
        workspace_root: std::path::PathBuf::from("/tmp/qaqh-subagent-tests"),
        permission_level: qaqh_tools::workspace::PermissionLevel::WorkspaceWrite,
        sandbox: qaqh_tool_core::tool_api::SandboxMode::Main,
        sandbox_spec: qaqh_tool_core::tool_api::SandboxSpec::disabled(),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: std::time::Duration::from_secs(5),
        cancellation: qaqh_tools::workspace::tool_api::CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: qaqh_tool_core::tool_api::ToolCallSource::Model,
    }
}

#[tokio::test]
async fn send_message_defaults_to_trigger_delivery() {
    let host = DeliverySpyHost::with_children(Vec::new());
    let tool = SendMessageTool { host: host.clone() };
    let output = tool
        .execute(
            &collab_ctx("root-1"),
            AgentMessageArgs {
                to: "child-sub".to_string(),
                message: "act on the task".to_string(),
                mode: None,
            },
        )
        .await
        .expect("send");
    assert_eq!(output.delivery, "trigger");
    assert_eq!(
        host.deliveries.lock().expect("deliveries").as_slice(),
        &[InterAgentDelivery::Trigger]
    );
}

#[tokio::test]
async fn send_message_explicit_queue_mode_is_preserved() {
    let host = DeliverySpyHost::with_children(Vec::new());
    let tool = SendMessageTool { host };
    let output = tool
        .execute(
            &collab_ctx("root-1"),
            AgentMessageArgs {
                to: "child-sub".to_string(),
                message: "for the next turn".to_string(),
                mode: Some("queue".to_string()),
            },
        )
        .await
        .expect("send");
    assert_eq!(output.delivery, "queue");
}

#[tokio::test]
async fn default_spawn_name_skips_taken_siblings() {
    let host = DeliverySpyHost::with_children(vec![
        DeliverySpyHost::child_listing("root-1", "lead"),
        DeliverySpyHost::child_listing("child-sub", "sub"),
    ]);
    let tool = SpawnSubagentTool {
        host: Arc::clone(&host) as Arc<dyn SubagentHost>,
    };
    let args = || SpawnSubagentArgs {
        task_description: "do it".to_string(),
        agent_name: None,
        context: None,
        mode: None,
    };
    let first = tool
        .execute(&collab_ctx("root-1"), args())
        .await
        .expect("first spawn");
    assert_eq!(first.name, "sub_2", "兄弟已占用 sub,默认名顺延");
    let second = tool
        .execute(&collab_ctx("root-1"), args())
        .await
        .expect("second spawn");
    assert_eq!(second.name, "sub_3", "连续无名 spawn 不得复用同名路径");
}

#[tokio::test]
async fn explicit_spawn_name_passes_through_untouched() {
    let host = DeliverySpyHost::with_children(vec![
        DeliverySpyHost::child_listing("root-1", "lead"),
        DeliverySpyHost::child_listing("child-sub", "sub"),
    ]);
    let tool = SpawnSubagentTool { host };
    let output = tool
        .execute(
            &collab_ctx("root-1"),
            SpawnSubagentArgs {
                task_description: "do it".to_string(),
                agent_name: Some("worker".to_string()),
                context: None,
                mode: None,
            },
        )
        .await
        .expect("spawn");
    assert_eq!(output.name, "worker");
}
