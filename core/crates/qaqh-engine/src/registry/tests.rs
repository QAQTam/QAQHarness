use super::*;

struct StderrLogger;
impl log::Log for StderrLogger {
    fn enabled(&self, _metadata: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        eprintln!("[{}] {}", record.level(), record.args());
    }
    fn flush(&self) {}
}

static STDERR_LOGGER: StderrLogger = StderrLogger;

fn install_stderr_logger() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {

        let _ = log::set_logger(&STDERR_LOGGER);
        log::set_max_level(log::LevelFilter::Info);
    });
}

#[cfg(unix)]
#[test]
fn probe_output_returns_fast_command_output() {
    let mut command = Command::new("sh");
    command.args(["-c", "echo hi"]);
    let output = probe_output(command, Duration::from_secs(5)).expect("应拿到输出");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hi");
}

#[test]
fn probe_output_times_out_instead_of_blocking() {
    let mut command = Command::new("sleep");
    command.arg("30");
    let started = Instant::now();
    assert!(
        probe_output(command, Duration::from_millis(200)).is_none(),
        "超时应当返回 None"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "必须在超时后立刻返回，实测 {:?}",
        started.elapsed()
    );
}

#[cfg(unix)]
#[test]
fn probe_output_survives_grandchild_holding_the_pipe() {
    let mut command = Command::new("sh");
    command.args(["-c", "sleep 30 & echo hi"]);
    let started = Instant::now();
    let output = probe_output(command, Duration::from_millis(300));
    assert!(output.is_some(), "子进程已退出，应拿到（可能是空的）输出");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "管道 EOF 不可信，不得为它无限等待；实测 {:?}",
        started.elapsed()
    );
}

#[test]
fn probe_output_missing_program_is_none() {
    let command = Command::new("qaqh-no-such-program-xyz");
    assert!(probe_output(command, Duration::from_millis(200)).is_none());
}

#[tokio::test]
async fn spawn_failure_preserves_the_session_baseline() {
    let owners = test_owner_dir();
    owners
        .ensure_session("strict-model", None, false)
        .expect("business row");
    owners
        .get_or_create("strict-model")
        .update_metadata(qaqh_session::db::sessions::SessionColumnPatch {
            model_selection: Some(qaqh_protocol::SettingOverride::Use(
                qaqh_protocol::ModelSelection {
                    provider_id: "missing-provider-for-regression".into(),
                    model_id: "missing-model".into(),
                    options: Default::default(),
                },
            )),
            ..Default::default()
        })

        .await
        .expect("invalid selection fixture");
    let mut registry = AgentRegistry::new(owners);
    for _ in 0..2 {
        assert!(registry.spawn_new("strict-model").is_err());
        assert!(!registry.is_running("strict-model"));
    }
    assert_eq!(
        registry.owners.session_parent("strict-model").expect("row"),
        None
    );
}

fn team_member(
    team_id: &str,
    member_id: &str,
    name: &str,
    head_session_id: &str,
    reply_to: Option<&str>,
) -> crate::team::MemberIdentity {
    crate::team::MemberIdentity {
        team_id: team_id.to_string(),
        member_id: member_id.to_string(),
        name: name.to_string(),
        role: if reply_to.is_none() { "lead" } else { "teammate" }.to_string(),
        interaction_policy: qaqh_protocol::InteractionPolicy::Interactive,
        head_session_id: head_session_id.to_string(),
        reply_to_member_id: reply_to.map(str::to_string),
        created_at_ms: unix_ms(),
    }
}

#[test]
fn list_agents_reports_residency_and_canonical_status() {
    let root = test_owner_dir().allocate_session();
    let child = "0198f1a0-0000-7000-8000-000000000011".to_string();

    let mut registry = AgentRegistry::new(test_owner_dir());

    registry
        .owners
        .ensure_session(child.as_str(), Some(&root), true)
        .expect("ensure child business row");
    registry.teams.register(team_member(&root, "m-lead", "lead", &root, None));
    registry
        .teams
        .register(team_member(&root, child.as_str(), "review", child.as_str(), Some("m-lead")));
    registry
        .residency
        .insert(child.as_str().to_string(), ListedAgentResidency::Unloaded);

    let listed = registry
        .list_agents_with_state_for_caller(&root)
        .expect("list agents with state");
    let child_state = listed
        .iter()
        .find(|agent| agent.member_id == child.as_str())
        .expect("child listing");

    assert_eq!(child_state.status, ListedAgentStatus::PendingInit);
    assert_eq!(child_state.residency, ListedAgentResidency::Unloaded);
    assert!(
        child_state.outcome.is_none(),
        "result plane retired: terminal answer rides the canonical return message"
    );
}

#[test]
fn message_quota_rejects_in_flight_and_outbound_over_limit() {
    let mut registry = AgentRegistry::new(test_owner_dir());
    registry.set_message_quota_limits(2, 3);

    assert!(
        registry.admit_outbound_message("root", "/root", 2).is_err(),
        "in-flight at limit must reject"
    );
    assert!(registry.admit_outbound_message("root", "/root", 0).is_ok());
    assert!(registry.admit_outbound_message("root", "/root", 0).is_ok());
    assert!(registry.admit_outbound_message("root", "/root", 0).is_ok());
    assert!(
        registry.admit_outbound_message("root", "/root", 0).is_err(),
        "outbound at limit must reject"
    );
    assert!(
        registry
            .admit_outbound_message("root", "/root/child", 0)
            .is_ok(),
        "each author has its own outbound budget"
    );
    assert!(
        registry
            .admit_outbound_message("root-2", "/root", 0)
            .is_ok(),
        "each root tree has its own outbound budget"
    );
}

fn test_owner_dir() -> std::sync::Arc<qaqh_session::owner::OwnerDirectory> {
    let dir = Box::leak(Box::new(tempfile::tempdir().expect("tempdir")));
    std::sync::Arc::new(
        qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db"),
    )
}

#[tokio::test]
async fn cancelled_goal_turn_defers_audit_and_retrigger() {

    let owners = test_owner_dir();
    let session_id = "ses-cancel-audit";
    let turn_id = "turn-cancelled-cont";
    owners
        .ensure_session(session_id, None, false)
        .expect("session row");
    owners
        .db()
        .write_blocking(|conn| {
            qaqh_session::db::goals::create_goal(
                conn,
                session_id,
                "goal-cancel-1",
                "keep the goal alive",
                None,
            )
            .map(|row| row.goal_id)
        })
        .expect("goal row");

    let owner = owners.get_or_create(session_id);
    owner
        .start_turn(turn_id, Some("input-goal-cont-1".to_string()))
        .await
        .expect("turn row");
    owner
        .append_block(qaqh_protocol::BlockView {
            block_id: qaqh_protocol::BlockId::new("block-goal-cont-1".to_string())
                .expect("block id"),
            turn_id: Some(
                qaqh_protocol::TurnId::new(turn_id.to_string()).expect("turn id"),
            ),
            ord: 0,
            kind: qaqh_protocol::BlockKind::User,
            content: qaqh_protocol::ContentRef::Inline {
                text: "<qaqh_goal_continuation goal_id=\"goal-cancel-1\">Continue working toward the active goal</qaqh_goal_continuation>".to_string(),
            },
            tool_call_id: None,
            created_at_ms: 0,
            actor: Some(qaqh_protocol::BlockActor::System),
            purpose: Some(qaqh_protocol::InputPurpose::TriggerTurn),
            model: None,
            usage: None,
            generated_ms: None,
            images: vec![],
            attachments: vec![],
            inter_agent: None,
            subagent_terminal: None,
        })
        .await
        .expect("goal-cont input block");
    owner
        .finish_turn(
            turn_id,
            qaqh_protocol::TurnTerminal::Cancelled { code: "cancelled".to_string() },
            None,
        )
        .await
        .expect("finish cancelled turn");

    let mut registry = AgentRegistry::new(owners.clone());
    registry.route_goal_terminal(&crate::session_loop::TurnTerminalNotice {
        session_id: session_id.to_string(),
        turn_id: turn_id.to_string(),
        terminal: qaqh_protocol::TurnTerminal::Cancelled {
            code: "cancelled".to_string(),
        },
        error: None,
        trigger: None,
    });

    let row = owners
        .db()
        .read_blocking(|conn| qaqh_session::db::goals::get_goal(conn, session_id))
        .expect("read goal")
        .expect("goal row");
    assert_eq!(
        row.status,
        qaqh_protocol::GoalStatus::Active,
        "单次取消不得封 goal"
    );
    assert_eq!(row.empty_turns, 0, "Cancelled 不计入空回复");
}

#[tokio::test]
async fn idle_unload_on_idle_lead_keeps_teammate_resident() {
    use crate::provider_job::ProviderRequestSpec;
    use crate::session_loop::SessionLoop;
    use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

    fn assemble_test_loop(
        owners: &std::sync::Arc<qaqh_session::owner::OwnerDirectory>,
        dir: &std::path::Path,
        session_id: &str,
    ) -> std::sync::Arc<SessionLoop> {
        let owner = owners.get_or_create(session_id);
        let manager = crate::tool_registration::build_tool_manager(
            std::sync::Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default()),
        );
        let port = std::sync::Arc::new(WorkspaceToolPort::new(
            session_id,
            manager,
            ToolPolicySnapshot::workspace_write(dir.join("ws")),
            owner.lifecycle(),
            std::sync::Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));
        let provider = qaqh_llm::ProviderConfig::chat(
            "http://127.0.0.1:1",
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
            qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        let spec = ProviderRequestSpec::new(provider, 1024);

        SessionLoop::new(session_id, owner, port, spec, dir.to_path_buf())
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let owners = std::sync::Arc::new(
        qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db"),
    );
    owners
        .ensure_session("ses-idle-parent", None, false)
        .expect("parent row");
    owners
        .ensure_session("ses-idle-child", Some("ses-idle-parent"), false)
        .expect("child row");

    let parent_handle = owners.get_or_create("ses-idle-parent");
    let child_handle = owners.get_or_create("ses-idle-child");

    let mut registry = AgentRegistry::new(owners.clone());
    let parent_loop = assemble_test_loop(&owners, dir.path(), "ses-idle-parent");

    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let child_loop = assemble_test_loop(&owners, dir.path(), "ses-idle-child");
    registry.instances.insert(
        "ses-idle-parent".to_string(),
        AgentInstance {
            session_id: "ses-idle-parent".to_string(),
            loop_: parent_loop,
        },
    );
    registry.instances.insert(
        "ses-idle-child".to_string(),
        AgentInstance {
            session_id: "ses-idle-child".to_string(),
            loop_: child_loop,
        },
    );
    registry.teams.register(team_member(
        "ses-idle-parent",
        "ses-idle-child",
        "worker",
        "ses-idle-child",
        Some("m-lead"),
    ));

    let unloaded = registry.unload_idle_sessions(1);
    assert!(
        unloaded.contains(&"ses-idle-parent".to_string()),
        "空闲 Lead 自身必须可卸载: {unloaded:?}"
    );
    assert_eq!(
        std::sync::Arc::strong_count(&parent_handle),
        1,
        "seed 根 owner 目录引用必须摘除（v4.4 P1-2 既有行为）"
    );
    assert!(
        !unloaded.contains(&"ses-idle-child".to_string())
            || registry.instances.get("ses-idle-child").is_none(),
        "队友仅按自身闲置时钟独立判定，绝不随 Lead 连坐"
    );
    assert!(
        registry.instances.contains_key("ses-idle-child"),
        "ADR-0053: Lead 卸载不得 abandon 在册队友"
    );
    assert!(
        std::sync::Arc::strong_count(&child_handle) > 1
            && owners.peek("ses-idle-child").is_some(),
        "队友 owner 目录项不随 Lead 连坐回收"
    );
}

#[test]
fn shutdown_tree_clears_tool_hosts_slot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let owners = std::sync::Arc::new(
        qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db"),
    );
    let weak_owners = std::sync::Arc::downgrade(&owners);

    let service = crate::service::QaqhService {
        roots: std::sync::Arc::new(std::sync::OnceLock::new()),
        shells: std::sync::Arc::new(crate::shell::ShellRegistry::new()),
        hub: std::sync::OnceLock::new(),
        owners: owners.clone(),
        siwc: std::sync::OnceLock::new(),
        dsaccount: std::sync::OnceLock::new(),
    };
    let hosts = crate::tool_hosts::SessionToolHosts::from_service(&service);
    let trusted_folders = {
        let _guard = crate::test_env::ENV_LOCK.blocking_lock();
        std::sync::Arc::new(qaqh_tools::workspace::TrustedFolderStore::load_default())
    };
    let registry = std::sync::Arc::new(std::sync::Mutex::new(AgentRegistry::new_for_tree(
        String::new(),
        owners,
        std::sync::Arc::new(crate::ExecSessionManager::new()),
        trusted_folders,
        Some(std::sync::Arc::clone(&hosts)),
    )));
    assert_eq!(std::sync::Arc::strong_count(&hosts), 2);

    registry.lock().expect("lock registry").shutdown_tree();
    assert_eq!(
        std::sync::Arc::strong_count(&hosts),
        1,
        "shutdown_tree 必须清空 tool_hosts 断开 QaqhService <-> SessionToolHosts 强引用环"
    );
    drop(hosts);
    drop(registry);
    drop(service);
    assert_eq!(
        weak_owners.strong_count(),
        0,
        "断开环后 OwnerDirectory 与 QaqhService 必须可被完整释放"
    );
}

fn assemble_loop_for_test(
    owners: &std::sync::Arc<qaqh_session::owner::OwnerDirectory>,
    dir: &std::path::Path,
    session_id: &str,
    base_url: &str,
) -> std::sync::Arc<crate::session_loop::SessionLoop> {
    use crate::provider_job::ProviderRequestSpec;
    use crate::session_loop::SessionLoop;
    use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

    let owner = owners.get_or_create(session_id);
    let manager = crate::tool_registration::build_tool_manager(std::sync::Arc::new(
        qaqh_tools::workspace::todo::MemoryTodoHost::default(),
    ));
    let port = std::sync::Arc::new(WorkspaceToolPort::new(
        session_id,
        manager,
        ToolPolicySnapshot::workspace_write(dir.join("ws")),
        owner.lifecycle(),
        std::sync::Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
    ));
    let provider = qaqh_llm::ProviderConfig::chat(
        base_url,
        "sk-test",
        "test-model",
        None,
        None,
        qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
        qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
        true,
        None,
    );
    let spec = ProviderRequestSpec::new(provider, 1024);
    SessionLoop::new(session_id, owner, port, spec, dir.to_path_buf())
}

fn qaqh_runtime_provider_dto() -> crate::service::providers::types::ProviderUpsertDto {
    qaqh_runtime_provider_dto_at("http://127.0.0.1:1")
}

fn qaqh_runtime_provider_dto_at(base_url: &str) -> crate::service::providers::types::ProviderUpsertDto {
    crate::service::providers::types::ProviderUpsertDto {
        name: "Route Test Provider".to_string(),
        base_url: base_url.to_string(),
        wire: qaqh_config_schema::provider::Wire::Chat,
        credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
        headers: Default::default(),
        compat: None,
        api_key: crate::service::providers::types::SecretWrite::Set("sk-route-test".to_string()),
    }
}

fn sse_stop_server(first_failure_delay_ms: u64) -> String {
    let server = tiny_http::Server::http("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", server.server_addr());
    std::thread::spawn(move || {
        let header = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
            .expect("header");
        let payload = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        for (index, request) in server.incoming_requests().enumerate() {
            let mut request = request;
            let _ = request.as_reader().read_to_string(&mut String::new());
            if index == 0 {
                if first_failure_delay_ms > 0 {
                    std::thread::sleep(Duration::from_millis(first_failure_delay_ms));
                }
                let _ = request.respond(
                    tiny_http::Response::from_string("upstream unavailable").with_status_code(500),
                );
                continue;
            }
            let _ = request.respond(
                tiny_http::Response::from_string(payload)
                    .with_status_code(200)
                    .with_header(header.clone()),
            );
        }
    });
    url
}

async fn wait_turn_settled(
    loop_: &crate::session_loop::SessionLoop,
) {
    for _ in 0..400 {
        if loop_.active_turn().is_none() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("回合未在时限内收口");
}

fn inter_agent_trigger(
    root: &str,
    message_id: &str,
) -> crate::session_input::SessionTurnInput {
    crate::session_input::SessionTurnInput {
        text: "审查任务".to_string(),
        message_id: Some(message_id.to_string()),
        input_purpose: qaqh_protocol::InputPurpose::TriggerTurn,
        inter_agent: Some(crate::session_input::InterAgentEnvelope {
            message_id: message_id.to_string(),
            root_session_id: root.to_string(),
            author: "/root".to_string(),
            recipient: "/root/sub".to_string(),
            other_recipients: vec![],
            task_id: None,
            reply_to: None,
            causation_id: None,
            delivery: crate::session_input::InterAgentDelivery::Trigger,
            created_at_ms: 0,
        }),
        ..Default::default()
    }
}

static ROUTE_PROVIDER_SEEDED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

async fn seed_route_provider(service: &crate::QaqhService) {
    let revision = service
        .provider_catalog()
        .expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_upsert(
            "route-test-provider",
            &qaqh_runtime_provider_dto(),
            Some(revision),
        )
        .await
        .expect("provider");
    let revision = service
        .provider_catalog()
        .expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_model_upsert(
            "route-test-provider",
            "route-test-model",
            Some(revision),
            qaqh_config_schema::profile::ModelDef::default(),
        )
        .await
        .expect("model");
    let revision = service
        .provider_catalog()
        .expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_config_schema::profile::ModelSelection {
                provider_id: "route-test-provider".into(),
                model_id: "route-test-model".into(),
                options: Default::default(),
            },
        )
        .await
        .expect("default selection");
}

#[tokio::test]
async fn cancelled_child_terminal_does_not_retrigger_parent() {
    install_stderr_logger();
    let dir = tempfile::tempdir().expect("tempdir");

    let _env_guard = crate::test_env::ENV_LOCK.lock().await;
    let service = crate::test_env::isolated_service(&_env_guard);
    if ROUTE_PROVIDER_SEEDED.get().is_none() {
        seed_route_provider(&service).await;
        let _ = ROUTE_PROVIDER_SEEDED.set(());
    }
    let owners = service.owners.clone();
    let parent = "ses-route-parent".to_string();
    let child = "ses-route-child".to_string();
    owners.ensure_session(&parent, None, false).expect("parent row");
    owners.ensure_session(&child, Some(&parent), true).expect("child row");

    let notices: std::sync::Arc<std::sync::Mutex<Vec<crate::session_loop::TurnTerminalNotice>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let capture: crate::session_loop::TurnTerminalPort = {
        let notices = std::sync::Arc::clone(&notices);
        std::sync::Arc::new(move |notice| notices.lock().expect("notices").push(notice))
    };

    let provider_url = sse_stop_server(400);
    let parent_loop = assemble_loop_for_test(&owners, dir.path(), &parent, &provider_url);
    parent_loop.set_terminal_port(std::sync::Arc::clone(&capture));
    let child_loop = assemble_loop_for_test(&owners, dir.path(), &child, &provider_url);
    child_loop.set_terminal_port(capture);

    service
        .root_directory()
        .ensure_tree(&parent)
        .expect("ensure tree");
    let tree = service
        .root_directory()
        .tree_registry(&parent)
        .expect("tree registry");
    {
        let mut registry = tree.lock().expect("tree lock");

        registry
            .teams
            .register(team_member(&parent, "m-lead", "lead", &parent, None));
        registry.teams.register(team_member(
            &parent,
            child.as_str(),
            "sub",
            child.as_str(),
            Some("m-lead"),
        ));
        for (session_id, loop_) in [(&parent, &parent_loop), (&child, &child_loop)] {
            registry.instances.insert(
                session_id.to_string(),
                AgentInstance {
                    session_id: session_id.to_string(),
                    loop_: std::sync::Arc::clone(loop_),
                },
            );
        }
    }

    child_loop
        .send_input(inter_agent_trigger(&parent, "msg-trig-1"))
        .expect("child trigger");
    assert!(child_loop.cancel_turn(None), "cancel accepted");
    wait_turn_settled(&child_loop).await;
    let cancelled_notice = {
        let notices = notices.lock().expect("notices");
        let notice = notices.first().expect("cancelled notice captured");
        assert!(
            notice.trigger.is_some(),
            "inter-agent 触发的回合终态必须携带触发信封"
        );
        assert!(
            matches!(notice.terminal, qaqh_protocol::TurnTerminal::Cancelled { .. }),
            "首捕获终态应为 Cancelled: {:?}",
            notice.terminal
        );
        crate::session_loop::TurnTerminalNotice {
            session_id: notice.session_id.clone(),
            turn_id: notice.turn_id.clone(),
            terminal: notice.terminal.clone(),
            error: notice.error.clone(),
            trigger: notice.trigger.clone(),
        }
    };
    assert!(parent_loop.active_turn().is_none(), "前置:父会话必须空闲");
    tree
        .lock()
        .expect("tree lock")
        .route_turn_terminal(cancelled_notice);
    assert!(
        parent_loop.active_turn().is_none(),
        "被取消的子代理终态不得唤醒父会话"
    );

    child_loop
        .send_input(inter_agent_trigger(&parent, "msg-trig-2"))
        .expect("second child trigger");
    wait_turn_settled(&child_loop).await;
    let completed_notice = {
        let notices = notices.lock().expect("notices");
        let notice = notices.last().expect("failed notice captured");
        assert!(
            matches!(notice.terminal, qaqh_protocol::TurnTerminal::Completed),
            "对照终态应为 Completed: {:?}",
            notice.terminal
        );
        crate::session_loop::TurnTerminalNotice {
            session_id: notice.session_id.clone(),
            turn_id: notice.turn_id.clone(),
            terminal: notice.terminal.clone(),
            error: notice.error.clone(),
            trigger: notice.trigger.clone(),
        }
    };
    tree
        .lock()
        .expect("tree lock")
        .route_turn_terminal(completed_notice);
    assert!(
        parent_loop.active_turn().is_none(),
        "Completed 终态必须静默不唤醒父会话(改由显式 send_message 汇报)"
    );
}

#[tokio::test]
async fn listed_agents_project_last_terminal_and_answer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let owners = test_owner_dir();
    let root = owners.allocate_session();
    let dummy_url = "http://127.0.0.1:1";

    let mut registry = AgentRegistry::new(owners.clone());
    registry
        .teams
        .register(team_member(&root, "m-lead", "lead", &root, None));

    let sessions = [
        ("ses-list-unloaded-completed", "done_unloaded", "全部通过", ListedAgentResidency::Unloaded),
        ("ses-list-unloaded-failed", "broken_unloaded", "", ListedAgentResidency::Unloaded),
        ("ses-list-unloaded-cancelled", "stopped_unloaded", "", ListedAgentResidency::Unloaded),
        ("ses-list-loaded-completed", "done_loaded", "全部通过", ListedAgentResidency::Loaded),
        ("ses-list-loaded-failed", "broken_loaded", "", ListedAgentResidency::Loaded),
        ("ses-list-loaded-cancelled", "stopped_loaded", "", ListedAgentResidency::Loaded),
    ];
    for (session_id, name, answer, residency) in sessions {
        owners.ensure_session(session_id, Some(&root), true).expect("child row");
        registry
            .teams
            .register(team_member(&root, session_id, name, session_id, Some("m-lead")));
        registry.residency.insert(session_id.to_string(), residency);
        if residency == ListedAgentResidency::Loaded {
            registry.instances.insert(
                session_id.to_string(),
                AgentInstance {
                    session_id: session_id.to_string(),
                    loop_: assemble_loop_for_test(&owners, dir.path(), session_id, dummy_url),
                },
            );
        }
        let owner = owners.get_or_create(session_id);
        let turn_id = format!("turn-{session_id}");
        owner
            .start_turn(&turn_id, Some(format!("input-{session_id}")))
            .await
            .expect("turn row");
        if !answer.is_empty() {
            owner
                .append_block(answer_block(session_id, &turn_id, answer))
                .await
                .expect("answer block");
        }
        let terminal = if name.contains("done_") {
            qaqh_protocol::TurnTerminal::Completed
        } else if name.contains("broken_") {
            qaqh_protocol::TurnTerminal::Failed {
                code: "provider_failed".to_string(),
                message: "上游断连".to_string(),
            }
        } else {
            qaqh_protocol::TurnTerminal::Cancelled {
                code: "turn_cancelled".to_string(),
            }
        };
        owner
            .finish_turn(&turn_id, terminal, None)
            .await
            .expect("finish turn");
    }

    let listed = registry
        .list_agents_with_state_for_caller(&root)
        .expect("list agents with state");
    let by_name = |name: &str| {
        listed
            .iter()
            .find(|agent| agent.name == name)
            .unwrap_or_else(|| panic!("listing for {name}"))
    };
    for suffix in ["unloaded", "loaded"] {
        let completed = by_name(&format!("done_{suffix}"));
        assert_eq!(completed.status, ListedAgentStatus::Completed, "{suffix}");
        let outcome = completed.outcome.as_ref().expect("completed outcome");
        assert_eq!(outcome.exit_code, 0);
        assert_eq!(outcome.answer.as_deref(), Some("全部通过"));

        let failed = by_name(&format!("broken_{suffix}"));
        assert_eq!(failed.status, ListedAgentStatus::Errored, "{suffix}");
        let outcome = failed.outcome.as_ref().expect("failed outcome");
        assert_eq!(outcome.exit_code, 1);
        assert_eq!(outcome.answer.as_deref(), Some("上游断连"));

        let cancelled = by_name(&format!("stopped_{suffix}"));
        assert_eq!(cancelled.status, ListedAgentStatus::Interrupted, "{suffix}");
        assert!(cancelled.outcome.is_none(), "取消没有结论,不造答案 ({suffix})");
    }
}

fn answer_block(session: &str, turn: &str, text: &str) -> qaqh_protocol::BlockView {
    qaqh_protocol::BlockView {
        block_id: qaqh_protocol::BlockId::new(format!("block-{session}-{turn}"))
            .expect("block id"),
        turn_id: Some(qaqh_protocol::TurnId::new(turn.to_string()).expect("turn id")),
        ord: 1,
        kind: qaqh_protocol::BlockKind::Answer,
        content: qaqh_protocol::ContentRef::Inline {
            text: text.to_string(),
        },
        tool_call_id: None,
        created_at_ms: 0,
        actor: Some(qaqh_protocol::BlockActor::Subagent),
        purpose: None,
        model: None,
        usage: None,
        generated_ms: None,
        images: vec![],
        attachments: vec![],
        inter_agent: None,
        subagent_terminal: None,
    }
}

async fn assemble_wait_agent_test_harness(
    provider_url: &str,
) -> (
    tempfile::TempDir,
    crate::service::QaqhService,
    std::sync::Arc<crate::session_loop::SessionLoop>,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let owners = std::sync::Arc::new(
        qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db"),
    );
    owners.ensure_session("ses-wait-root", None, false).expect("root row");
    owners
        .ensure_session("ses-wait-child", Some("ses-wait-root"), true)
        .expect("child row");

    let child_owner = owners.get_or_create("ses-wait-child");
    child_owner
        .start_turn("turn-wait-1", Some("input-wait-1".to_string()))
        .await
        .expect("turn row");
    child_owner
        .finish_turn(
            "turn-wait-1",
            qaqh_protocol::TurnTerminal::Completed,
            None,
        )
        .await
        .expect("finish turn");

    let service = crate::service::QaqhService {
        roots: std::sync::Arc::new(std::sync::OnceLock::new()),
        shells: std::sync::Arc::new(crate::shell::ShellRegistry::new()),
        hub: std::sync::OnceLock::new(),
        owners: owners.clone(),
        siwc: std::sync::OnceLock::new(),
        dsaccount: std::sync::OnceLock::new(),
    };
    let hosts = crate::tool_hosts::SessionToolHosts::from_service(&service);
    let trusted_folders = {
        let _guard = crate::test_env::ENV_LOCK.lock().await;
        std::sync::Arc::new(qaqh_tools::workspace::TrustedFolderStore::load_default())
    };
    let directory = std::sync::Arc::new(crate::actors::directory::RootDirectory::new(
        owners.clone(),
        std::sync::Arc::new(crate::ExecSessionManager::new()),
        trusted_folders,
        hosts,
    ));
    if service.roots.set(std::sync::Arc::clone(&directory)).is_err() {
        panic!("roots slot");
    }
    directory.ensure_tree("ses-wait-root").expect("ensure tree");
    let tree = directory
        .tree_registry("ses-wait-root")
        .expect("tree registry");

    {
        let mut registry = tree.lock().expect("tree lock");
        registry.teams.register(team_member(
            "ses-wait-root",
            "m-lead",
            "lead",
            "ses-wait-root",
            None,
        ));
        registry.teams.register(team_member(
            "ses-wait-root",
            "ses-wait-child",
            "sub",
            "ses-wait-child",
            Some("m-lead"),
        ));
        registry.residency.insert(
            "ses-wait-child".to_string(),
            ListedAgentResidency::Loaded,
        );
        registry.instances.insert(
            "ses-wait-child".to_string(),
            AgentInstance {
                session_id: "ses-wait-child".to_string(),
                loop_: assemble_loop_for_test(&owners, dir.path(), "ses-wait-child", provider_url),
            },
        );
    }

    let child_loop = tree
        .lock()
        .expect("tree lock")
        .loop_for("ses-wait-child")
        .expect("child loop");
    (dir, service, child_loop)
}

#[tokio::test]
async fn wait_agent_does_not_settle_while_child_turn_is_inflight() {
    use qaqh_subagent::SubagentHost;

    let provider_url = sse_stop_server(1_500);
    let (_dir, service, child_loop) = assemble_wait_agent_test_harness(&provider_url).await;

    child_loop
        .send_input(input_for("第二回合"))
        .expect("second turn triggered");

    let first = service
        .wait_agent(qaqh_subagent::WaitAgentRequest {
            caller_session_id: "ses-wait-root",
            timeout: std::time::Duration::from_secs(1),
            should_cancel: &|| false,
            targets: &["ses-wait-child".to_string()],
        })
        .await;
    assert!(
        matches!(first, Ok(qaqh_subagent::WaitAgentOutcome::TimedOut)),
        "子代理在飞时不得假醒 Settled: {first:?}"
    );

    wait_turn_settled(&child_loop).await;
    let second = service
        .wait_agent(qaqh_subagent::WaitAgentRequest {
            caller_session_id: "ses-wait-root",
            timeout: std::time::Duration::from_secs(5),
            should_cancel: &|| false,
            targets: &["ses-wait-child".to_string()],
        })
        .await;
    assert!(
        matches!(second, Ok(qaqh_subagent::WaitAgentOutcome::Settled)),
        "回合收口后必须 Settled: {second:?}"
    );
}

#[tokio::test]
async fn wait_agent_settles_when_idle_child_has_only_explicit_queue_input() {
    use qaqh_subagent::SubagentHost;

    let (_dir, service, child_loop) = assemble_wait_agent_test_harness("http://127.0.0.1:1").await;
    let mut queued = input_for("待下轮消费的排队输入");
    queued.input_purpose = qaqh_protocol::InputPurpose::QueueOnly;
    child_loop.send_input(queued).expect("queue-only accepted");

    let outcome = service
        .wait_agent(qaqh_subagent::WaitAgentRequest {
            caller_session_id: "ses-wait-root",
            timeout: std::time::Duration::from_millis(200),
            should_cancel: &|| false,
            targets: &["ses-wait-child".to_string()],
        })
        .await;
    assert!(
        matches!(outcome, Ok(qaqh_subagent::WaitAgentOutcome::Settled)),
        "空闲子代理收到显式 QueueOnly 后 wait_agent 不得死等超时: {outcome:?}"
    );
    let listed = service
        .list_agents("ses-wait-root")
        .await
        .expect("list agents");
    let child = listed
        .iter()
        .find(|agent| agent.member_id == "ses-wait-child")
        .expect("child listed");
    assert_eq!(child.status, ListedAgentStatus::Completed);
}

fn input_for(text: &str) -> crate::session_input::SessionTurnInput {
    crate::session_input::SessionTurnInput {
        text: text.to_string(),
        message_id: Some(format!("in-{text}")),
        ..Default::default()
    }
}

#[tokio::test]
async fn activity_snapshot_is_event_driven_with_monotonic_seq() {

    install_stderr_logger();
    let _dir = tempfile::tempdir().expect("tempdir");
    let _env_guard = crate::test_env::ENV_LOCK.lock().await;
    let service = crate::test_env::isolated_service(&_env_guard);

    let provider_url = sse_stop_server(400);
    let mut revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_upsert(
            "activity-provider",
            &qaqh_runtime_provider_dto_at(&provider_url),
            Some(revision),
        )
        .await
        .expect("provider");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_model_upsert(
            "activity-provider",
            "activity-model",
            Some(revision),
            qaqh_config_schema::profile::ModelDef::default(),
        )
        .await
        .expect("model");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_config_schema::profile::ModelSelection {
                provider_id: "activity-provider".into(),
                model_id: "activity-model".into(),
                options: Default::default(),
            },
        )
        .await
        .expect("default selection");

    let root = "ses-activity-root".to_string();
    service
        .owners
        .ensure_session(&root, None, false)
        .expect("root row");
    let handle = service
        .root_directory()
        .ensure_tree(&root)
        .expect("ensure tree");
    let tree = service
        .root_directory()
        .tree_registry(&root)
        .expect("tree registry");
    {
        let mut registry = tree.lock().expect("tree lock");
        registry.get_or_spawn(&root).expect("real spawn");
    }
    let loop_ = {
        let registry = tree.lock().expect("tree lock");
        registry.instances.get(&root).expect("spawned").loop_.clone()
    };

    loop_.send_input(input_for("活动快照第一回合")).expect("send");
    let mut idle_seen = false;
    for _ in 0..500 {
        let acts = service.root_directory().activities();
        if let Some(act) = acts.iter().find(|act| act.session_id == root)
            && act.state == qaqh_protocol::ActivityState::Idle
            && act.seq >= 2
        {
            idle_seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        idle_seen,
        "回合 1 必须以事件驱动 Idle 收口且 seq>=2(旧实现 seq 恒 0,必红)"
    );

    loop_.send_input(input_for("第二回合开跑即取消")).expect("send 2");
    let mut running2 = false;
    for _ in 0..500 {
        let acts = service.root_directory().activities();
        if let Some(act) = acts.iter().find(|act| act.session_id == root)
            && act.state == qaqh_protocol::ActivityState::Running
        {
            running2 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(running2, "回合 2 Running 必须可见(首响应延迟 400ms)");
    assert!(loop_.cancel_turn(None), "取消必须命中活动回合");
    let mut cancelling_seq = None;
    for _ in 0..500 {
        let acts = service.root_directory().activities();
        if let Some(act) = acts.iter().find(|act| act.session_id == root)
            && act.state == qaqh_protocol::ActivityState::Cancelling
        {
            cancelling_seq = Some(act.seq);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let cancelling_seq =
        cancelling_seq.expect("Cancelling 必须先于 Idle 可见(cancel_turn 同步发射)");
    let mut idle2 = false;
    for _ in 0..500 {
        let acts = service.root_directory().activities();
        if let Some(act) = acts.iter().find(|act| act.session_id == root)
            && act.state == qaqh_protocol::ActivityState::Idle
            && act.seq > cancelling_seq
        {
            idle2 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(idle2, "回合 2 必须以 Idle 收口(seq > Cancelling)");

    let acts = service.root_directory().activities();
    let act = acts
        .iter()
        .find(|act| act.session_id == root)
        .expect("root listed");
    let cells = handle
        .cells
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cell = cells.get(&root).expect("activity cell");
    assert_eq!(act.seq, cell.seq, "seq 同源");
    assert_eq!(act.state, cell.state, "state 同源");
    assert_eq!(act.turn_id, cell.turn_id, "turn_id 同源");
    assert_eq!(act.updated_at, cell.updated_at_ms, "updated_at 同源");
    assert!(act.seq >= 5, "五次迁移(Running/Idle/Running/Cancelling/Idle)单调计数");
    assert!(act.turn_id.is_some(), "turn_id 全程携带");
    drop(cells);

    tree.lock()
        .expect("tree lock")
        .instances
        .remove(&root);
    crate::actors::root_actor::refresh_activity(&handle, &tree);
    assert!(
        !handle
            .cells
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains_key(&root),
        "卸载会话不得残留 cells"
    );
}

#[tokio::test]
async fn subagent_handoff_successor_stays_under_parent() {
    install_stderr_logger();
    let _dir = tempfile::tempdir().expect("tempdir");
    let _env_guard = crate::test_env::ENV_LOCK.lock().await;
    let service = crate::test_env::isolated_service(&_env_guard);

    let mut revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_upsert(
            "fork-provider",
            &qaqh_runtime_provider_dto_at("http://127.0.0.1:1"),
            Some(revision),
        )
        .await
        .expect("provider");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_model_upsert(
            "fork-provider",
            "fork-model",
            Some(revision),
            qaqh_config_schema::profile::ModelDef::default(),
        )
        .await
        .expect("model");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_config_schema::profile::ModelSelection {
                provider_id: "fork-provider".into(),
                model_id: "fork-model".into(),
                options: Default::default(),
            },
        )
        .await
        .expect("default selection");

    let parent = "ses-fork-root".to_string();
    let child = "ses-fork-child".to_string();
    service
        .owners
        .ensure_session(&parent, None, false)
        .expect("root row");
    service
        .owners
        .ensure_session(&child, Some(&parent), false)
        .expect("child row");
    service.root_directory().ensure_tree(&parent).expect("ensure tree");

    let owner = service.owners.get_or_create(&child);
    owner.start_turn("turn-seal", None).await.expect("seal turn");
    service
        .owners
        .db()
        .write_blocking({
            let child = child.clone();
            move |conn| {
                qaqh_session::db::tool_calls::upsert_tool_call(
                    conn,
                    &qaqh_session::db::tool_calls::ToolCallUpsert {
                        call_id: "call-seal".to_string(),
                        session_id: child.clone(),
                        turn_id: "turn-seal".to_string(),
                        tool_name: "handoff".to_string(),
                        args_json: Some(
                            serde_json::json!({
                                "handoff_doc": "## 待决\n- 后继接管",
                                "work_summary": "子代理交接"
                            })
                            .to_string(),
                        ),
                        status: "succeeded",
                    },
                )?;
                qaqh_session::db::handoff::mark_handoff_sealed(conn, &child)?;
                Ok::<_, qaqh_session::db::DbError>(())
            }
        })
        .expect("seal fixture");

    let directory = std::sync::Arc::clone(service.root_directory());
    let successor = directory
        .fork_handoff_successor(&child)
        .await
        .expect("fork")
        .expect("fork produced successor");

    let successor_parent: Option<String> = service
        .owners
        .db()
        .read_blocking(move |conn| {
            let value = qaqh_session::db::sessions::session_parent(&conn, &successor)?;
            Ok::<_, qaqh_session::db::DbError>(value)
        })
        .expect("read successor parent");
    assert_eq!(
        successor_parent.as_deref(),
        Some(parent.as_str()),
        "子代理 handoff 后继必须保持原 parent_session_id（旧实现 None 叛逃顶层，必红）"
    );
}

#[tokio::test]
async fn sealed_child_completed_does_not_retrigger_parent() {
    install_stderr_logger();
    let dir = tempfile::tempdir().expect("tempdir");
    let _env_guard = crate::test_env::ENV_LOCK.lock().await;
    let service = crate::test_env::isolated_service(&_env_guard);
    let stop_url = sse_stop_server(0);
    let mut revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_upsert(
            "seal-provider",
            &qaqh_runtime_provider_dto_at(&stop_url),
            Some(revision),
        )
        .await
        .expect("provider");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_model_upsert(
            "seal-provider",
            "seal-model",
            Some(revision),
            qaqh_config_schema::profile::ModelDef::default(),
        )
        .await
        .expect("model");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_config_schema::profile::ModelSelection {
                provider_id: "seal-provider".into(),
                model_id: "seal-model".into(),
                options: Default::default(),
            },
        )
        .await
        .expect("default selection");

    let parent = "ses-seal-parent".to_string();
    let child = "ses-seal-child".to_string();
    service.owners.ensure_session(&parent, None, false).expect("parent row");
    service
        .owners
        .ensure_session(&child, Some(&parent), false)
        .expect("child row");
    service.root_directory().ensure_tree(&parent).expect("ensure tree");
    let tree = service
        .root_directory()
        .tree_registry(&parent)
        .expect("tree registry");

    let owner_p = service.owners.get_or_create(&parent);
    let manager_p = crate::tool_registration::build_tool_manager(std::sync::Arc::new(
        qaqh_tools::workspace::todo::MemoryTodoHost::default(),
    ));
    let port_p = std::sync::Arc::new(crate::tool_job::WorkspaceToolPort::new(
        &parent,
        manager_p,
        crate::tool_job::ToolPolicySnapshot::workspace_write(dir.path().join("ws")),
        owner_p.lifecycle(),
        std::sync::Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
    ));
    let mut provider_p = qaqh_llm::ProviderConfig::chat(
        "http://127.0.0.1:1",
        "sk-test",
        "test-model",
        None,
        None,
        qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
        qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
        true,
        None,
    );
    provider_p.retry = Some(qaqh_config_schema::provider::RetrySpec { max_retries: 1, ..Default::default() });
    let parent_loop = crate::session_loop::SessionLoop::new(
        &parent,
        owner_p,
        port_p,
        crate::provider_job::ProviderRequestSpec::new(provider_p, 1024),
        dir.path().to_path_buf(),
    );
    let child_loop = assemble_loop_for_test(&service.owners, dir.path(), &child, &stop_url);

    let notices: std::sync::Arc<std::sync::Mutex<Vec<crate::session_loop::TurnTerminalNotice>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    child_loop.set_terminal_port({
        let notices = std::sync::Arc::clone(&notices);
        std::sync::Arc::new(move |notice| notices.lock().expect("notices").push(notice))
    });
    {
        let mut registry = tree.lock().expect("tree lock");
        registry
            .teams
            .register(team_member(&parent, "m-lead", "lead", &parent, None));
        registry.teams.register(team_member(
            &parent,
            child.as_str(),
            "sub",
            child.as_str(),
            Some("m-lead"),
        ));
        registry.instances.insert(
            parent.clone(),
            AgentInstance {
                session_id: parent.clone(),
                loop_: std::sync::Arc::clone(&parent_loop),
            },
        );
    }

    child_loop
        .send_input(inter_agent_trigger(&parent, "msg-trig-1"))
        .expect("child trigger 1");
    wait_turn_settled(&child_loop).await;
    let notice = {
        let mut guard = notices.lock().expect("notices");
        let notice = guard.pop().expect("notice 1");
        assert!(
            matches!(notice.terminal, qaqh_protocol::TurnTerminal::Completed),
            "对照终态应为 Completed: {:?}",
            notice.terminal
        );
        notice
    };
    tree.lock().expect("tree lock").route_turn_terminal(notice);
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !parent_loop.turn_inflight(),
        "未封箱子会话 Completed 也不得自动推送唤醒父会话(单通道 send_message)"
    );

    service
        .owners
        .db()
        .write_blocking({
            let child = child.clone();
            move |conn| {
                qaqh_session::db::handoff::mark_handoff_sealed(conn, &child)
                    .map_err(qaqh_session::db::DbError::from)
            }
        })
        .expect("seal child");
    child_loop
        .send_input(inter_agent_trigger(&parent, "msg-trig-2"))
        .expect("child trigger 2");
    wait_turn_settled(&child_loop).await;
    let notice = {
        let mut guard = notices.lock().expect("notices");
        let notice = guard.pop().expect("notice 2");
        assert!(matches!(notice.terminal, qaqh_protocol::TurnTerminal::Completed));
        notice
    };
    tree.lock().expect("tree lock").route_turn_terminal(notice);
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !parent_loop.turn_inflight(),
        "已封箱子会话的 Completed 不得推送父会话(旧实现空正文假完成,必红)"
    );
}

#[tokio::test]
async fn unload_idle_lead_never_evicts_busy_teammate() {
    install_stderr_logger();
    let dir = tempfile::tempdir().expect("tempdir");
    let owners = std::sync::Arc::new(
        qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db"),
    );
    let parent = "ses-unload-parent".to_string();
    let child = "ses-unload-child".to_string();
    owners.ensure_session(&parent, None, false).expect("parent row");
    owners.ensure_session(&child, Some(&parent), false).expect("child row");

    let parent_loop = assemble_loop_for_test(&owners, dir.path(), &parent, "http://127.0.0.1:1");

    tokio::time::sleep(Duration::from_millis(1200)).await;
    let sse_url = sse_stop_server(1500);
    let child_loop = assemble_loop_for_test(&owners, dir.path(), &child, &sse_url);

    let mut registry = AgentRegistry::new(owners.clone());
    for (id, loop_) in [(&parent, &parent_loop), (&child, &child_loop)] {
        registry.instances.insert(
            id.to_string(),
            AgentInstance {
                session_id: id.to_string(),
                loop_: std::sync::Arc::clone(loop_),
            },
        );
    }
    registry.teams.register(team_member(
        &parent,
        child.as_str(),
        "sub",
        child.as_str(),
        Some("m-lead"),
    ));

    child_loop.send_input(input_for("长跑任务")).expect("child turn");
    let mut busy = false;
    for _ in 0..300 {
        if child_loop.turn_inflight() {
            busy = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(busy, "子代理回合必须在飞");

    let unloaded = registry.unload_idle_sessions(1);
    assert!(
        unloaded.contains(&parent),
        "ADR-0053: Lead 空闲即独立卸载,不再被在飞队友阻塞: {unloaded:?}"
    );
    assert!(!unloaded.contains(&child), "在飞队友绝不被动刀");
    assert!(registry.instances.contains_key(&child), "子代理未被强杀");

    wait_turn_settled(&child_loop).await;
    for _ in 0..400 {
        let child_idle = registry
            .instances
            .get(&child)
            .is_some_and(|instance| {
                instance.loop_.activity_state() == qaqh_protocol::ActivityState::Idle
                    && instance.loop_.idle_secs() >= 1
            });
        if child_idle {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let unloaded = registry.unload_idle_sessions(1);
    assert!(unloaded.contains(&child), "队友按自身闲置时钟独立卸载: {unloaded:?}");
    assert!(
        registry.instances.get(&parent).is_none()
            && registry.instances.get(&child).is_none(),
        "Lead 已在上一阶段独立卸载,队友达阈值后各自回收,与连坐无关"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduled_handoff_fork_does_not_panic_on_tokio_worker_and_delivers_doc() {
    install_stderr_logger();
    let _env_guard = crate::test_env::ENV_LOCK.lock().await;
    let service = crate::test_env::isolated_service(&_env_guard);
    let stop_url = sse_stop_server(0);
    let mut revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_upsert(
            "sched-fork-provider",
            &qaqh_runtime_provider_dto_at(&stop_url),
            Some(revision),
        )
        .await
        .expect("provider");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_model_upsert(
            "sched-fork-provider",
            "sched-fork-model",
            Some(revision),
            qaqh_config_schema::profile::ModelDef::default(),
        )
        .await
        .expect("model");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_config_schema::profile::ModelSelection {
                provider_id: "sched-fork-provider".into(),
                model_id: "sched-fork-model".into(),
                options: Default::default(),
            },
        )
        .await
        .expect("default selection");

    let sealed = "ses-sched-fork-src".to_string();
    service
        .owners
        .ensure_session(&sealed, None, false)
        .expect("sealed row");
    let owner = service.owners.get_or_create(&sealed);
    let mut events = owner.subscribe_v3();
    owner
        .start_turn("turn-sched-seal", None)
        .await
        .expect("seal turn");
    let doc_text = "## 交接正文\n- 下一棒接力 P6-1";
    service
        .owners
        .db()
        .write_blocking({
            let sealed = sealed.clone();
            move |conn| {
                qaqh_session::db::tool_calls::upsert_tool_call(
                    conn,
                    &qaqh_session::db::tool_calls::ToolCallUpsert {
                        call_id: "call-sched-seal".to_string(),
                        session_id: sealed.clone(),
                        turn_id: "turn-sched-seal".to_string(),
                        tool_name: "handoff".to_string(),
                        args_json: Some(
                            serde_json::json!({
                                "handoff_doc": doc_text,
                                "work_summary": "封箱交接测试"
                            })
                            .to_string(),
                        ),
                        status: "succeeded",
                    },
                )?;
                qaqh_session::db::handoff::mark_handoff_sealed(conn, &sealed)?;
                Ok::<_, qaqh_session::db::DbError>(())
            }
        })
        .expect("seal fixture");

    let directory = std::sync::Arc::clone(service.root_directory());
    let handle = crate::handoff_fork_schedule::schedule_after_terminal_with_delay(
        &directory,
        &sealed,
        Duration::from_millis(10),
    )
    .expect("sealed session must schedule handoff fork");
    handle
        .await
        .expect("scheduled handoff fork task must not panic on tokio worker");

    let successor = service
        .owners
        .db()
        .read_blocking({
            let sealed = sealed.clone();
            move |conn| qaqh_session::db::handoff::handoff_chain_head(conn, &sealed)
        })
        .expect("read chain head");
    assert_ne!(successor, sealed, "封箱会话必须产出新后继");

    let expected_input_id = format!("handoff-doc:{sealed}:turn-sched-seal");
    let mut delivered: Option<(Option<String>, Option<String>)> = None;
    for _ in 0..200 {
        delivered = service
            .owners
            .db()
            .read_blocking({
                let successor = successor.clone();
                move |conn| {
                    let row: Option<(Option<String>, Option<String>)> = conn
                        .query_row(
                            "SELECT t.input_id, b.payload_json
                             FROM turns t
                             JOIN blocks b ON b.turn_id = t.turn_id AND b.kind = 'user'
                             WHERE t.session_id = ?1
                             ORDER BY t.seq ASC, b.ord ASC
                             LIMIT 1",
                            [&successor],
                            |row| Ok((row.get(0)?, row.get(1)?)),
                        )
                        .ok();
                    Ok::<_, qaqh_session::db::DbError>(row)
                }
            })
            .expect("read successor turn and user block");
        if delivered.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (delivered_input_id, user_payload) =
        delivered.expect("后继会话必须落库首回合及其 handoff-doc 用户块");
    assert_eq!(
        delivered_input_id.as_deref(),
        Some(expected_input_id.as_str()),
        "后继会话必须收到 handoff-doc 权威首回合"
    );
    assert!(
        user_payload
            .as_deref()
            .is_some_and(|payload| payload.contains("下一棒接力 P6-1")),
        "后继会话首条输入块必须携带完整交接文档正文: {user_payload:?}"
    );

    let mut saw_sealed_event = false;
    while let Ok(event) = events.try_recv() {
        if let qaqh_protocol::SessionEvent::HandoffSealed {
            sealed_session_id,
            successor_session_id,
            ..
        } = &event.event
        {
            if sealed_session_id.as_str() == sealed && successor_session_id.as_str() == successor {
                saw_sealed_event = true;
                break;
            }
        }
    }
    assert!(
        saw_sealed_event,
        "封箱会话必须广播 HandoffSealed 权威事件"
    );

    let _ = directory.unload_tree_of(&successor).await;
}

#[tokio::test]
async fn idle_unload_evicts_empty_root_actor_and_preserves_subscribed_owner() {
    let dir = tempfile::tempdir().expect("tempdir");
    let owners = std::sync::Arc::new(
        qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db"),
    );
    owners.ensure_session("ses-idle-root", None, false).expect("root row");
    let service = crate::service::QaqhService {
        roots: std::sync::Arc::new(std::sync::OnceLock::new()),
        shells: std::sync::Arc::new(crate::shell::ShellRegistry::new()),
        hub: std::sync::OnceLock::new(),
        owners: owners.clone(),
        siwc: std::sync::OnceLock::new(),
        dsaccount: std::sync::OnceLock::new(),
    };
    let hosts = crate::tool_hosts::SessionToolHosts::from_service(&service);
    let trusted_folders = {
        let _guard = crate::test_env::ENV_LOCK.lock().await;
        std::sync::Arc::new(qaqh_tools::workspace::TrustedFolderStore::load_default())
    };
    let directory = std::sync::Arc::new(crate::actors::directory::RootDirectory::new(
        owners.clone(),
        std::sync::Arc::new(crate::ExecSessionManager::new()),
        trusted_folders,
        hosts,
    ));
    directory.ensure_tree("ses-idle-root").expect("ensure tree");
    let root_id = qaqh_protocol::SessionId::new("ses-idle-root").expect("root id");
    let watched_owner = owners.get_or_create("ses-idle-root");
    let subscriber = watched_owner.subscribe_v3();

    let tree = directory.tree_registry("ses-idle-root").expect("tree registry");
    {
        let mut registry = tree.lock().expect("tree lock");
        registry.instances.insert(
            "ses-idle-root".to_string(),
            AgentInstance {
                session_id: "ses-idle-root".to_string(),
                loop_: assemble_loop_for_test(
                    &owners,
                    dir.path(),
                    "ses-idle-root",
                    "http://127.0.0.1:9/",
                ),
            },
        );
    }
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;

    let unloaded = directory.unload_idle_sessions(1);
    assert_eq!(unloaded, vec!["ses-idle-root".to_string()]);
    assert!(
        directory.tree_registry("ses-idle-root").is_some(),
        "仍有在线订阅者时不得摘除根 actor"
    );
    assert!(
        owners.peek("ses-idle-root").is_some(),
        "仍有在线订阅者时不得回收 SessionOwner"
    );

    drop(subscriber);
    let second = directory.unload_idle_sessions(1);
    assert!(second.is_empty(), "第二轮不应重复上报已卸载会话: {second:?}");
    assert!(
        owners.peek("ses-idle-root").is_none(),
        "退订后下一轮 sweep 必须回收无订阅者的 SessionOwner"
    );
    assert!(
        directory.tree_registry("ses-idle-root").is_none(),
        "空树必须在退订后的 sweep 中摘除根 actor"
    );
    assert!(directory.all_trees().is_empty());
    drop(root_id);
}

#[test]
fn format_probe_value_prefixes_bare_versions() {
    assert_eq!(format_probe_value("node", "v22.12.0"), "node v22.12.0");
    assert_eq!(format_probe_value("pnpm", "9.15.0"), "pnpm 9.15.0");
    assert_eq!(format_probe_value("python3", "Python 3.12.0"), "Python 3.12.0");
    assert_eq!(
        format_probe_value("git", "git version 2.47.0"),
        "git version 2.47.0"
    );
    assert_eq!(
        format_probe_value("rustc", "rustc 1.85.0 (4d91de4e4 2025-02-17)"),
        "rustc 1.85.0 (4d91de4e4 2025-02-17)"
    );
}

#[tokio::test]
async fn failed_teammate_interjects_busy_lead_with_result_free_trace_and_no_midturn_answer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let _env_guard = crate::test_env::ENV_LOCK.lock().await;
    let service = crate::test_env::isolated_service(&_env_guard);
    if ROUTE_PROVIDER_SEEDED.get().is_none() {
        seed_route_provider(&service).await;
        let _ = ROUTE_PROVIDER_SEEDED.set(());
    }
    let stop_url = sse_stop_server(0);
    let owners = service.owners.clone();
    let nonce = ulid::Ulid::generate();
    let parent = format!("ses-fail-trace-parent-{nonce}");
    let child = format!("ses-fail-trace-child-{nonce}");
    let turn_id = format!("turn-fail-trace-{nonce}");
    let answer_block_id = format!("blk-midturn-ans-{nonce}");
    let call_id = format!("call-trace-{nonce}");
    let active_turn_raw = format!("turn-lead-busy-{nonce}");
    let active_input_raw = format!("input-lead-busy-{nonce}");
    owners
        .ensure_session(&parent, None, true)
        .expect("parent row");
    owners
        .ensure_session(&child, Some(&parent), true)
        .expect("child row");

    let parent_loop = assemble_loop_for_test(&owners, dir.path(), &parent, &stop_url);
    let _child_loop = assemble_loop_for_test(&owners, dir.path(), &child, &stop_url);

    owners
        .db()
        .write_blocking({
            let child = child.clone();
            let turn_id = turn_id.clone();
            let answer_block_id = answer_block_id.clone();
            let call_id = call_id.clone();
            move |conn| {
                qaqh_session::db::turns::start_turn(conn, &turn_id, &child, None)?;
                let answer_view = qaqh_protocol::BlockView {
                    block_id: qaqh_protocol::BlockId::new(answer_block_id.clone()).unwrap(),
                    turn_id: Some(qaqh_protocol::TurnId::new(turn_id.clone()).unwrap()),
                    ord: 1,
                    kind: qaqh_protocol::BlockKind::Answer,
                    content: qaqh_protocol::ContentRef::Inline {
                        text: "MIDTURN-ASSISTANT-NOISE".to_string(),
                    },
                    tool_call_id: None,
                    created_at_ms: 0,
                    actor: Some(qaqh_protocol::BlockActor::Agent),
                    purpose: None,
                    model: None,
                    usage: None,
                    generated_ms: None,
                    images: Vec::new(),
                    attachments: Vec::new(),
                    inter_agent: None,
                    subagent_terminal: None,
                };
                qaqh_session::db::timeline::append_block(
                    conn,
                    &qaqh_session::db::timeline::NewBlock {
                        block_id: answer_block_id,
                        session_id: child.clone(),
                        turn_id: Some(turn_id.clone()),
                        kind: "answer".to_string(),
                        text: Some("MIDTURN-ASSISTANT-NOISE".to_string()),
                        call_id: None,
                        payload_json: serde_json::to_string(&answer_view).unwrap(),
                    },
                )?;
                qaqh_session::db::tool_calls::upsert_tool_call(
                    conn,
                    &qaqh_session::db::tool_calls::ToolCallUpsert {
                        call_id: call_id.clone(),
                        session_id: child.clone(),
                        turn_id: turn_id.clone(),
                        tool_name: "exec_command".to_string(),
                        args_json: Some(r#"{"cmd":"cargo test"}"#.to_string()),
                        status: "succeeded",
                    },
                )?;
                qaqh_session::db::tool_calls::finish_tool_call(
                    conn,
                    &qaqh_session::db::tool_calls::ToolCallFinish {
                        call_id,
                        session_id: child.clone(),
                        turn_id,
                        tool_name: "exec_command".to_string(),
                        args_json: Some(r#"{"cmd":"cargo test"}"#.to_string()),
                        status: "succeeded",
                        exec_session_id: None,
                        interaction_id: None,
                        output_text: Some("SECRET-TOOL-RESULT".to_string()),
                        output_content_id: None,
                        output_truncated: false,
                        diff_text: None,
                        code_delta: None,
                        metrics: None,
                        effects: Vec::new(),
                        view: None,
                        failure: None,
                    },
                )?;
                Ok::<_, qaqh_session::db::DbError>(())
            }
        })
        .expect("seed child failed turn");

    // Hold lead in an active turn without running provider to observe steer injection directly.
    let active_turn_id = qaqh_protocol::TurnId::new(active_turn_raw).unwrap();
    let active_input_id = qaqh_protocol::InputId::new(active_input_raw.clone()).unwrap();
    {
        let mut sm = parent_loop.engine.sm.lock().expect("sm lock");
        sm.active_turn = Some(crate::turn_engine::state::ActiveTurnState::start(
            crate::turn_engine::state::QueuedTurnInput {
                text: "working".to_string(),
                message_id: Some(active_input_raw.clone()),
                as_system: false,
                purpose: qaqh_protocol::InputPurpose::TriggerTurn,
                widget_context: None,
                images: Vec::new(),
                attachments: Vec::new(),
                inter_agent: None,
                subagent_terminal: None,
                turn_config: parent_loop.turn_config(),
            },
            active_turn_id.clone(),
            active_input_id,
        ));
    }
    *parent_loop.runtime.lock().expect("runtime lock") =
        Some(crate::turn_runtime::TurnRuntime::new(None));
    parent_loop
        .owner
        .start_turn(active_turn_id.as_str(), Some(active_input_raw))
        .await
        .expect("persist lead active turn");

    let mut registry = AgentRegistry::new(owners);
    registry
        .teams
        .register(team_member(&parent, "m-lead", "lead", &parent, None));
    registry.teams.register(team_member(
        &parent,
        child.as_str(),
        "coder",
        child.as_str(),
        Some("m-lead"),
    ));
    registry.instances.insert(
        parent.clone(),
        AgentInstance {
            session_id: parent.clone(),
            loop_: std::sync::Arc::clone(&parent_loop),
        },
    );

    let trigger = crate::session_input::InterAgentEnvelope {
        message_id: "trig-fail-1".to_string(),
        root_session_id: parent.clone(),
        author: parent.clone(),
        recipient: child.clone(),
        other_recipients: Vec::new(),
        task_id: None,
        reply_to: None,
        causation_id: None,
        delivery: crate::session_input::InterAgentDelivery::Trigger,
        created_at_ms: 1,
    };
    registry.route_turn_terminal(crate::session_loop::TurnTerminalNotice {
        session_id: child.clone(),
        turn_id: turn_id.to_string(),
        terminal: qaqh_protocol::TurnTerminal::Failed {
            code: "provider_incomplete".to_string(),
            message: "stream dropped".to_string(),
        },
        error: Some("stream dropped".to_string()),
        trigger: Some(trigger),
    });

    assert_eq!(
        parent_loop.engine.queued_inputs(),
        0,
        "busy lead must receive failure via Interject steer, not queued behind active turn"
    );
    let steers = parent_loop
        .runtime
        .lock()
        .expect("runtime lock")
        .as_ref()
        .expect("runtime present")
        .steers
        .clone();
    assert_eq!(steers.len(), 1, "expected one interjected failure notice");
    let body = &steers[0];
    assert!(body.contains("state=\"error\""), "missing error state: {body}");
    assert!(body.contains(&format!("session_id: {child}")), "missing session_id: {body}");
    assert!(body.contains(&format!("turn_id: {turn_id}")), "missing turn_id: {body}");
    assert!(body.contains("provider_incomplete"), "missing error code: {body}");
    assert!(body.contains("stream dropped"), "missing error message: {body}");
    assert!(body.contains("exec_command [succeeded]"), "missing tool trace: {body}");
    assert!(body.contains("cargo test"), "missing tool args: {body}");
    assert!(
        !body.contains("MIDTURN-ASSISTANT-NOISE"),
        "mid-turn assistant text must not leak into failure notice: {body}"
    );
    assert!(
        !body.contains("SECRET-TOOL-RESULT"),
        "tool result payload must not leak into failure notice: {body}"
    );
}
