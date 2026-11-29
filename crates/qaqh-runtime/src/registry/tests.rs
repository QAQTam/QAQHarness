use super::*;

/// 测试 stderr logger:route_turn_terminal 的 warn(投递失败原因)无 daemon
/// 日志管道可见,测试内直连捕获。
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
        // SAFETY: 测试进程单线程串行(RUST_TEST_THREADS=1),首次安装无竞争。
        let _ = log::set_logger(&STDERR_LOGGER);
        log::set_max_level(log::LevelFilter::Info);
    });
}

/// 正常路径：探测命令秒回，输出拿得到。
#[cfg(unix)] // Windows 无 sh：存量环境失败，与探测逻辑无关
#[test]
fn probe_output_returns_fast_command_output() {
    let mut command = Command::new("sh");
    command.args(["-c", "echo hi"]);
    let output = probe_output(command, Duration::from_secs(5)).expect("应拿到输出");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hi");
}

/// BUG-2026-09-15-02 的直接回归：命令本身不退出时，探测必须限时返回而非
/// 永久阻塞。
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

/// 同一条缺陷的**精确形状**：被探测程序已经退出，但它的后代继承了管道
/// 写端 → `Command::output()` 会一直等到后代退出（这里 30s），daemon 的
/// 启动就此卡死。`probe_output` 必须把总耗时压在超时预算内。
///
/// 变异验证：把 [`probe_output`] 里的 `recv_timeout` 换回阻塞式读取
/// （或改用 `Command::output()`），本测试立刻红。
#[cfg(unix)] // 同上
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

/// 程序不存在时降级为 None，而不是 panic 或挂起。
#[test]
fn probe_output_missing_program_is_none() {
    let command = Command::new("qaqh-no-such-program-xyz");
    assert!(probe_output(command, Duration::from_millis(200)).is_none());
}

/// A missing model selection cannot silently start the global/default model.
#[tokio::test]
async fn spawn_failure_preserves_the_session_baseline() {
    let owners = test_owner_dir();
    owners
        .ensure_session("strict-model", None, false)
        .expect("business row");
    owners
        .get_or_create("strict-model")
        .update_metadata(qaqh_session::db::sessions::SessionColumnPatch {
            model_selection: Some(qaqh_core_vocab::SettingOverride::Use(
                qaqh_core_vocab::ModelSelection {
                    provider_id: "missing-provider-for-regression".into(),
                    model_id: "missing-model".into(),
                    options: Default::default(),
                },
            )),
            ..Default::default()
        })
        // P1-2:`update_metadata` 改 async。本用例是 `#[tokio::test]`
        // (current_thread)——泵任务与调用方共用这一条线程,同步等回执必死锁,
        // await 才是正确形态;断言与 fixture 意图不变。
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

/// ADR-0014：独立结果面退役——listing 的 residency 与状态从 canonical
/// 会话态派生；outcome 不再承载终答（终答经回传消息进父会话 mailbox）。
#[test]
fn list_agents_reports_residency_and_canonical_status() {
    let root = test_owner_dir().allocate_session();
    let child = "0198f1a0-0000-7000-8000-000000000011".to_string();
    let child_path = AgentPath::parse("/root/review").expect("child path");
    let now = unix_ms();

    let mut registry = AgentRegistry::new(test_owner_dir());
    registry
        .register_root_agent(&root, now)
        .expect("register root metadata");
    // 子会话业务行(血缘 = 根)。
    registry
        .owners
        .ensure_session(child.as_str(), Some(&root), true)
        .expect("ensure child business row");
    registry
        .agent_catalog
        .register(AgentMetadata {
            root_session_id: root.clone(),
            agent_id: child.clone(),
            agent_path: child_path.clone(),
            parent_agent_path: Some(AgentPath::root()),
            nickname: None,
            role: Some("review".to_string()),
            created_at_ms: now,
        })
        .expect("register child metadata");
    registry
        .residency
        .insert(child.as_str().to_string(), ListedAgentResidency::Unloaded);

    let listed = registry
        .list_agents_with_state_for_caller(&root, "/root")
        .expect("list agents with state");
    let child_state = listed
        .iter()
        .find(|agent| agent.agent_id == child.as_str())
        .expect("child listing");
    // 从未开回合 → canonical NeverStarted → PendingInit。
    assert_eq!(child_state.status, ListedAgentStatus::PendingInit);
    assert_eq!(child_state.residency, ListedAgentResidency::Unloaded);
    assert!(
        child_state.outcome.is_none(),
        "result plane retired: terminal answer rides the canonical return message"
    );
}

/// 消息配额:in-flight 与累计 outbound 双闸,按 root/author 隔离。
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

/// 测试 owner 目录:tempdir 业务库(dir 泄漏至进程结束,测试进程可接受)。
fn test_owner_dir() -> std::sync::Arc<qaqh_session::owner::OwnerDirectory> {
    let dir = Box::leak(Box::new(tempfile::tempdir().expect("tempdir")));
    std::sync::Arc::new(
        qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db"),
    )
}

/// 2026-11-17 事故回归：客户端连发 ConversationCancel 杀掉 9 个 NotStarted
/// 续跑轮，旧语义把它们全部按闸 3 计成"空回复"，3 连即把 Active goal 误封。
/// Cancelled 是明确的停止意图——不记空、不立即重触发，续跑交周期扫描兜底。
///
/// 反证（非空洞）：回合被播成真实的 goal 续跑轮（input 块带 marker、
/// 终态 Cancelled、无答案无工具）。移除 `route_goal_terminal` 的 Cancelled
/// 短路后旧路径照跑：`automatic=true && empty=true` → `empty_turns` 记成 1，
/// 本测试变红。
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
        .append_block(qaqh_ringing_v3::BlockView {
            block_id: qaqh_core_vocab::BlockId::new("block-goal-cont-1".to_string())
                .expect("block id"),
            turn_id: Some(
                qaqh_core_vocab::TurnId::new(turn_id.to_string()).expect("turn id"),
            ),
            ord: 0,
            kind: qaqh_ringing_v3::BlockKind::User,
            content: qaqh_core_vocab::ContentRef::Inline {
                text: "<qaqh_goal_continuation goal_id=\"goal-cancel-1\">Continue working toward the active goal</qaqh_goal_continuation>".to_string(),
            },
            tool_call_id: None,
            created_at_ms: 0,
            actor: Some(qaqh_ringing_v3::BlockActor::System),
            purpose: Some(qaqh_ringing_v3::InputPurpose::TriggerTurn),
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
            qaqh_core_vocab::TurnTerminal::Cancelled { code: "cancelled".to_string() },
            None,
        )
        .await
        .expect("finish cancelled turn");

    let mut registry = AgentRegistry::new(owners.clone());
    registry.route_goal_terminal(&qaqh_agent_runtime::session_loop::TurnTerminalNotice {
        session_id: session_id.to_string(),
        turn_id: turn_id.to_string(),
        terminal: qaqh_core_vocab::TurnTerminal::Cancelled {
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
        qaqh_core_vocab::GoalStatus::Active,
        "单次取消不得封 goal"
    );
    assert_eq!(row.empty_turns, 0, "Cancelled 不计入空回复");
}

/// P2-0 补漏反证：闲置卸载 **seed 之外**、被 `close` 顺带卸载的子代 `SessionOwner`。
///
/// 现场构造生产泄漏形状：父会话先装配（`last_activity_ms` 更早，达到闲置阈值），
/// 子循环在其后 1.2s 装配（自身未达阈值，不进 seed 快照，模拟父 Idle/子忙
/// 的等待窗口）。旧实现只对 seed 根 `take_session`，子代 owner 滞留
/// `OwnerDirectory`——`Arc::strong_count` 停在 2（目录+本地句柄）必红；
/// 新实现对整棵被卸载树回收，目录放手后只剩本地句柄 == 1 变绿。
#[tokio::test]
async fn idle_unload_reaps_descendant_session_owners() {
    use qaqh_agent_runtime::provider_job::ProviderRequestSpec;
    use qaqh_agent_runtime::session_loop::SessionLoop;
    use qaqh_agent_runtime::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

    fn assemble_test_loop(
        owners: &std::sync::Arc<qaqh_session::owner::OwnerDirectory>,
        dir: &std::path::Path,
        session_id: &str,
    ) -> std::sync::Arc<SessionLoop> {
        let owner = owners.get_or_create(session_id);
        let manager = qaqh_workspace::registration::build_tool_manager(
            std::sync::Arc::new(qaqh_workspace::todo::MemoryTodoHost::default()),
        );
        let port = std::sync::Arc::new(WorkspaceToolPort::new(
            session_id,
            manager,
            ToolPolicySnapshot::workspace_write(dir.join("ws")),
            owner.lifecycle(),
            std::sync::Arc::new(qaqh_process_tools::exec_session::ExecSessionManager::new()),
        ));
        let provider = qaqh_gate::ProviderConfig::chat(
            "http://127.0.0.1:1",
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_types::ThinkingParamMode::OpenAi,
            qaqh_types::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        let spec = ProviderRequestSpec::new(provider, 1024);
        // SessionLoop::new 消费一个 owner Arc——这正好复现生产形状：
        // loop 不 drop，目录外引用就永远存在。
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
    // 本地观察句柄（不计入目录）：断言 strong_count 用。
    let parent_handle = owners.get_or_create("ses-idle-parent");
    let child_handle = owners.get_or_create("ses-idle-child");

    let mut registry = AgentRegistry::new(owners.clone());
    let parent_loop = assemble_test_loop(&owners, dir.path(), "ses-idle-parent");
    // 父循环装配后等过 1s 阈值再装子循环：子代不进 seed 快照，只能被父
    // `close` 顺带卸载——正是被旧实现漏掉的回收对象。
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
    registry
        .link_subagent("ses-idle-parent", "ses-idle-child")
        .expect("link lineage");

    let unloaded = registry.unload_idle_sessions(1);
    assert_eq!(
        unloaded,
        vec!["ses-idle-parent".to_string()],
        "seed 只应包含达到阈值的父会话"
    );
    // 反证断言：目录已放手，唯一存活引用是本地句柄。旧实现此处子代
    // 目录引用滞留，strong_count == 2 变红。
    assert_eq!(
        std::sync::Arc::strong_count(&parent_handle),
        1,
        "seed 根 owner 目录引用必须摘除（v4.4 P1-2 既有行为）"
    );
    assert_eq!(
        std::sync::Arc::strong_count(&child_handle),
        1,
        "被顺带卸载的子代 owner 目录引用必须一并摘除（P2-0 补漏）"
    );
    assert!(
        owners.take_session("ses-idle-child").is_none(),
        "子代目录项已被回收，重复 take 应落空"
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
    // v4.10 P5-3 两段装配（与 init/shell_lock_tests 同构）：service 先以空
    // roots 槽构造，宿主束以克隆装配（共享同一 `Arc<OnceLock>`）。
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
        std::sync::Arc::new(qaqh_workspace::TrustedFolderStore::load_default())
    };
    let registry = std::sync::Arc::new(std::sync::Mutex::new(AgentRegistry::new_for_tree(
        String::new(),
        owners,
        std::sync::Arc::new(qaqh_agent_runtime::ExecSessionManager::new()),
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

// ── 子代理死点修复反证(2026-11-29) ────────────────────────────────────────

/// 测试装配:provider 指向必败端口(回合只在让出线程后快速失败收口),
/// 与 `idle_unload_reaps_descendant_session_owners` 的 assemble_test_loop 同构。
fn assemble_loop_for_test(
    owners: &std::sync::Arc<qaqh_session::owner::OwnerDirectory>,
    dir: &std::path::Path,
    session_id: &str,
    base_url: &str,
) -> std::sync::Arc<qaqh_agent_runtime::session_loop::SessionLoop> {
    use qaqh_agent_runtime::provider_job::ProviderRequestSpec;
    use qaqh_agent_runtime::session_loop::SessionLoop;
    use qaqh_agent_runtime::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

    let owner = owners.get_or_create(session_id);
    let manager = qaqh_workspace::registration::build_tool_manager(std::sync::Arc::new(
        qaqh_workspace::todo::MemoryTodoHost::default(),
    ));
    let port = std::sync::Arc::new(WorkspaceToolPort::new(
        session_id,
        manager,
        ToolPolicySnapshot::workspace_write(dir.join("ws")),
        owner.lifecycle(),
        std::sync::Arc::new(qaqh_process_tools::exec_session::ExecSessionManager::new()),
    ));
    let provider = qaqh_gate::ProviderConfig::chat(
        base_url,
        "sk-test",
        "test-model",
        None,
        None,
        qaqh_types::ThinkingParamMode::OpenAi,
        qaqh_types::CacheTokenField::PromptCacheHitTokens,
        true,
        None,
    );
    let spec = ProviderRequestSpec::new(provider, 1024);
    SessionLoop::new(session_id, owner, port, spec, dir.to_path_buf())
}

/// 路由测试的 provider 目录 DTO(catalog API 形状,见 provider_catalog_cas)。
fn qaqh_runtime_provider_dto() -> crate::service::providers::types::ProviderUpsertDto {
    qaqh_runtime_provider_dto_at("http://127.0.0.1:1")
}

/// 指定 base_url 的变体（活动快照反证指向本测试 sse 服务器）。
fn qaqh_runtime_provider_dto_at(base_url: &str) -> crate::service::providers::types::ProviderUpsertDto {
    crate::service::providers::types::ProviderUpsertDto {
        name: "Route Test Provider".to_string(),
        base_url: base_url.to_string(),
        wire: qaqh_types::Wire::Chat,
        credential: qaqh_types::CredentialSource::ApiKey,
        headers: Default::default(),
        compat: None,
        api_key: crate::service::providers::types::SecretWrite::Set("sk-route-test".to_string()),
    }
}

/// SSE 服务器:首响应 500(可延迟),其后恒应 200 stop 文本轮。取消语义
/// 对齐驱动器:干净的 200-stop 是 Terminal evidence,收口不落在飞取消;
/// 500 是 StartedUnknown 瞬态失败——取消落在等待/退避窗口内时终态必为
/// Cancelled。线程常驻到进程结束,与 agent-runtime 测试 harness 同律。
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

/// 等待回合收口(active_turn 清空);收口即终态通知已捕获(sink.finish_turn
/// 先于 clear_active)。
async fn wait_turn_settled(
    loop_: &qaqh_agent_runtime::session_loop::SessionLoop,
) {
    for _ in 0..400 {
        if loop_.active_turn().is_none() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("回合未在时限内收口");
}

/// inter-agent 触发消息(信封字段与 lifecycle.rs 的生产构造一比一)。
fn inter_agent_trigger(
    root: &str,
    message_id: &str,
) -> qaqh_agent_runtime::session_input::SessionTurnInput {
    qaqh_agent_runtime::session_input::SessionTurnInput {
        text: "审查任务".to_string(),
        message_id: Some(message_id.to_string()),
        input_purpose: qaqh_ringing_v3::InputPurpose::TriggerTurn,
        inter_agent: Some(qaqh_agent_runtime::session_input::InterAgentEnvelope {
            message_id: message_id.to_string(),
            root_session_id: root.to_string(),
            author: "/root".to_string(),
            recipient: "/root/sub".to_string(),
            other_recipients: vec![],
            task_id: None,
            reply_to: None,
            causation_id: None,
            delivery: qaqh_agent_runtime::session_input::InterAgentDelivery::Trigger,
            created_at_ms: 0,
        }),
        ..Default::default()
    }
}

/// 反证(修复 3·2026-11-29):被取消的子代理终态不得唤醒父会话。修复前
/// route_turn_terminal 仍以空正文 TriggerTurn 投递——空闲父会话被唤醒开出
/// 一轮无输入悬空回合(空 user 块被组装器跳过,请求尾部悬空),本用例必红;
/// 修复后取消路径早退,父会话保持空闲。对照组:Failed 终态照旧回传唤醒
/// (自动回调支柱不破)。
/// 仅测试首回传 provider 配置种子（在 `crate::test_env::ENV_LOCK` 保护下只播一次）。
static ROUTE_PROVIDER_SEEDED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

/// 首回传 provider 配置种子（route 系列用例共用；`ENV_LOCK` 下串行播种）。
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
            qaqh_profile::ModelDef::default(),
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
            qaqh_profile::ModelSelection {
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
    // 配置门(registry.send_ringing → session_effective_config)要求权威配置
    // 与可解析选择:持有进程级共享 ENV_LOCK 复用隔离数据根与 QaqhService,
    // 消除与同二进制内其它 --lib 测试的 QAQH_DATA_DIR 竞争。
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

    let notices: std::sync::Arc<std::sync::Mutex<Vec<qaqh_agent_runtime::session_loop::TurnTerminalNotice>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let capture: qaqh_agent_runtime::session_loop::TurnTerminalPort = {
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
        // register_root_agent 已建 /root 目录项,父会话无需再注册(重注册 =
        // DuplicateAgentPath)。
        registry.register_root_agent(&parent, unix_ms()).expect("root meta");
        registry
            .agent_catalog
            .register(AgentMetadata {
                root_session_id: parent.clone(),
                agent_id: child.clone(),
                agent_path: AgentPath::parse("/root/sub").expect("child path"),
                parent_agent_path: Some(AgentPath::root()),
                nickname: None,
                role: Some("sub".to_string()),
                created_at_ms: unix_ms(),
            })
            .expect("child catalog");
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

    // 子代理真实回合:inter-agent 触发 → 立即取消 → Cancelled 终态回捕。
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
            matches!(notice.terminal, qaqh_core_vocab::TurnTerminal::Cancelled { .. }),
            "首捕获终态应为 Cancelled: {:?}",
            notice.terminal
        );
        qaqh_agent_runtime::session_loop::TurnTerminalNotice {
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

    // 对照:Completed 终态照旧回传,父会话被唤醒开回合(自动回调支柱不破)。
    child_loop
        .send_input(inter_agent_trigger(&parent, "msg-trig-2"))
        .expect("second child trigger");
    wait_turn_settled(&child_loop).await;
    let completed_notice = {
        let notices = notices.lock().expect("notices");
        let notice = notices.last().expect("failed notice captured");
        assert!(
            matches!(notice.terminal, qaqh_core_vocab::TurnTerminal::Completed),
            "对照终态应为 Completed: {:?}",
            notice.terminal
        );
        qaqh_agent_runtime::session_loop::TurnTerminalNotice {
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
        parent_loop.active_turn().is_some(),
        "非取消终态必须照旧回传唤醒父会话"
    );
}

/// 反证(修复 2b·2026-11-29):listing 的状态/outcome 必须读最近回合终态
/// 权威(ADR-0018 outcome 面:Completed→终答,Failed→Errored+exit 1,
/// Cancelled→Interrupted 无答案)。修复前 loaded 一律 Running、outcome 恒
/// None——wait_agent 在子代理收工后永远拿到 running+无答案,本用例必红。
#[tokio::test]
async fn listed_agents_project_last_terminal_and_answer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let owners = test_owner_dir();
    let root = owners.allocate_session();
    let now = unix_ms();
    let dummy_url = "http://127.0.0.1:1";

    let mut registry = AgentRegistry::new(owners.clone());
    registry.register_root_agent(&root, now).expect("register root metadata");

    let sessions = [
        ("ses-list-unloaded-completed", "/root/done_unloaded", "全部通过", ListedAgentResidency::Unloaded),
        ("ses-list-unloaded-failed", "/root/broken_unloaded", "", ListedAgentResidency::Unloaded),
        ("ses-list-unloaded-cancelled", "/root/stopped_unloaded", "", ListedAgentResidency::Unloaded),
        ("ses-list-loaded-completed", "/root/done_loaded", "全部通过", ListedAgentResidency::Loaded),
        ("ses-list-loaded-failed", "/root/broken_loaded", "", ListedAgentResidency::Loaded),
        ("ses-list-loaded-cancelled", "/root/stopped_loaded", "", ListedAgentResidency::Loaded),
    ];
    for (session_id, path, answer, residency) in sessions {
        owners.ensure_session(session_id, Some(&root), true).expect("child row");
        registry
            .agent_catalog
            .register(AgentMetadata {
                root_session_id: root.clone(),
                agent_id: session_id.to_string(),
                agent_path: AgentPath::parse(path).expect("child path"),
                parent_agent_path: Some(AgentPath::root()),
                nickname: None,
                role: None,
                created_at_ms: now,
            })
            .expect("register child metadata");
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
        let terminal = if path.contains("done_") {
            qaqh_core_vocab::TurnTerminal::Completed
        } else if path.contains("broken_") {
            qaqh_core_vocab::TurnTerminal::Failed {
                code: "provider_failed".to_string(),
                message: "上游断连".to_string(),
            }
        } else {
            qaqh_core_vocab::TurnTerminal::Cancelled {
                code: "turn_cancelled".to_string(),
            }
        };
        owner
            .finish_turn(&turn_id, terminal, None)
            .await
            .expect("finish turn");
    }

    let listed = registry
        .list_agents_with_state_for_caller(&root, "/root")
        .expect("list agents with state");
    let by_path = |path: &str| {
        listed
            .iter()
            .find(|agent| agent.agent_path == path)
            .unwrap_or_else(|| panic!("listing for {path}"))
    };
    for suffix in ["unloaded", "loaded"] {
        let completed = by_path(&format!("/root/done_{suffix}"));
        assert_eq!(completed.status, ListedAgentStatus::Completed, "{suffix}");
        let outcome = completed.outcome.as_ref().expect("completed outcome");
        assert_eq!(outcome.exit_code, 0);
        assert_eq!(outcome.answer.as_deref(), Some("全部通过"));

        let failed = by_path(&format!("/root/broken_{suffix}"));
        assert_eq!(failed.status, ListedAgentStatus::Errored, "{suffix}");
        let outcome = failed.outcome.as_ref().expect("failed outcome");
        assert_eq!(outcome.exit_code, 1);
        assert_eq!(outcome.answer.as_deref(), Some("上游断连"));

        let cancelled = by_path(&format!("/root/stopped_{suffix}"));
        assert_eq!(cancelled.status, ListedAgentStatus::Interrupted, "{suffix}");
        assert!(cancelled.outcome.is_none(), "取消没有结论,不造答案 ({suffix})");
    }
}

/// answer 块(turn_answer_text 的读回形状)。
fn answer_block(session: &str, turn: &str, text: &str) -> qaqh_ringing_v3::BlockView {
    qaqh_ringing_v3::BlockView {
        block_id: qaqh_core_vocab::BlockId::new(format!("block-{session}-{turn}"))
            .expect("block id"),
        turn_id: Some(qaqh_core_vocab::TurnId::new(turn.to_string()).expect("turn id")),
        ord: 1,
        kind: qaqh_ringing_v3::BlockKind::Answer,
        content: qaqh_core_vocab::ContentRef::Inline {
            text: text.to_string(),
        },
        tool_call_id: None,
        created_at_ms: 0,
        actor: Some(qaqh_ringing_v3::BlockActor::Subagent),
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

/// `wait_agent` 系列反证共用装配：根+子代理已完成 1 轮历史（DB 呈 Idle），
/// 子代理 loop 在驻内存。
async fn assemble_wait_agent_test_harness(
    provider_url: &str,
) -> (
    tempfile::TempDir,
    crate::service::QaqhService,
    std::sync::Arc<qaqh_agent_runtime::session_loop::SessionLoop>,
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

    // 子代理第 1 轮历史:开回合 → 收口(Completed)。此后 DB 呈 Idle。
    let child_owner = owners.get_or_create("ses-wait-child");
    child_owner
        .start_turn("turn-wait-1", Some("input-wait-1".to_string()))
        .await
        .expect("turn row");
    child_owner
        .finish_turn(
            "turn-wait-1",
            qaqh_core_vocab::TurnTerminal::Completed,
            None,
        )
        .await
        .expect("finish turn");

    // 组装 QaqhService + RootDirectory(与 shutdown_tree_clears_tool_hosts_slot 同构)。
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
        std::sync::Arc::new(qaqh_workspace::TrustedFolderStore::load_default())
    };
    let directory = std::sync::Arc::new(crate::actors::directory::RootDirectory::new(
        owners.clone(),
        std::sync::Arc::new(qaqh_agent_runtime::ExecSessionManager::new()),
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
        registry
            .register_root_agent("ses-wait-root", unix_ms())
            .expect("root meta");
        registry
            .agent_catalog
            .register(AgentMetadata {
                root_session_id: "ses-wait-root".to_string(),
                agent_id: "ses-wait-child".to_string(),
                agent_path: AgentPath::parse("/root/sub").expect("child path"),
                parent_agent_path: Some(AgentPath::root()),
                nickname: None,
                role: Some("sub".to_string()),
                created_at_ms: unix_ms(),
            })
            .expect("child meta");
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

/// 反证(修复 2c·2026-11-29):wait_agent 的 settled 判据必须叠加内存在飞面。
/// `send_input` 同步置内存活动槽、`PersistStartTurn` 经驱动器异步落库——
/// 单看 DB 的 Idle 在「子代理已有回合史」时存在落库空窗:刚触发的第二回合
/// 会被误判 Settled。本用例:子代理有 1 轮历史(DB 呈 Idle),触发第二回合后
/// 立即 wait_agent。修复前第一拍即 Settled(子代理明明在跑),必红;修复后
/// 等到超时,回合收口后才 Settled。
#[tokio::test]
async fn wait_agent_does_not_settle_while_child_turn_is_inflight() {
    use qaqh_subagent::SubagentHost;

    // v4.12 P6-4：等待面改 `tokio::time::sleep` 后，驱动器不再被 `thread::sleep` 钉死，
    // 子代理回合可以在 1s 观察窗内真正收口——那样 `Settled` 是**正确**返回而非假醒，
    // 断言会退化成「回合必须慢于 1s」的时序赌博（实测 3 跑 2 绿 1 红）。
    // 故把上游首个 500 响应显式推迟到 1.5s：整个 1s 观察窗内回合必然在飞，
    // `TimedOut` 变成确定性判据，反证力度不降反升。
    let provider_url = sse_stop_server(1_500);
    let (_dir, service, child_loop) = assemble_wait_agent_test_harness(&provider_url).await;
    // 触发第二回合:同步置内存活动槽,DB 仍呈 Idle(落库空窗)。
    // v4.12 P6-3 起等待面是 `tokio::time::sleep`（不再钉死驱动器），因此
    // 「在飞」窗口由 fixture 的 500→重试→200 节奏保证：首拍仍是 TimedOut。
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

    // 让出线程:驱动器落库 → provider 500 重试 → 200 stop 收口(Completed 终态)。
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

/// 反证(边缘缺陷 1):已有回合史且空闲的子代理收到显式 `mode="queue"`
/// (`QueueOnly`) 后,`wait_agent` 不得误判在飞并死等至超时——应与
/// `list_agents` (`Completed`) 口径一致立即 `Settled`。
#[tokio::test]
async fn wait_agent_settles_when_idle_child_has_only_explicit_queue_input() {
    use qaqh_subagent::SubagentHost;

    let (_dir, service, child_loop) = assemble_wait_agent_test_harness("http://127.0.0.1:1").await;
    let mut queued = input_for("待下轮消费的排队输入");
    queued.input_purpose = qaqh_ringing_v3::InputPurpose::QueueOnly;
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
        .list_agents("ses-wait-root", "/root")
        .await
        .expect("list agents");
    let child = listed
        .iter()
        .find(|agent| agent.agent_id == "ses-wait-child")
        .expect("child listed");
    assert_eq!(child.status, ListedAgentStatus::Completed);
}

/// registry 测试用的用户输入构造。
fn input_for(text: &str) -> qaqh_agent_runtime::session_input::SessionTurnInput {
    qaqh_agent_runtime::session_input::SessionTurnInput {
        text: text.to_string(),
        message_id: Some(format!("in-{text}")),
        ..Default::default()
    }
}

/// D1-1 §2 反证：活动快照事件驱动单权威。真实 spawn 路径（`get_or_spawn`）
/// 注入 `ActivityEmit` → RootHandle cells；`directory.activities()` 与 cells
/// 同源、seq 严格单调、turn_id 全程携带；卸载回收后 cells 无残留。
/// 旧实现（查询时刻派生、seq 恒 0、Running 恒 turn_id=None）必红。
#[tokio::test]
async fn activity_snapshot_is_event_driven_with_monotonic_seq() {

    install_stderr_logger();
    let _dir = tempfile::tempdir().expect("tempdir");
    let _env_guard = crate::test_env::ENV_LOCK.lock().await;
    let service = crate::test_env::isolated_service(&_env_guard);
    // 配置门:权威配置 + 可解析选择(与 cancelled_child 同律;ENV_LOCK 串行,
    // 默认选择覆盖无并发竞争)。sse 首响应延迟 400ms 给取消留窗。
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
            qaqh_profile::ModelDef::default(),
        )
        .await
        .expect("model");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_profile::ModelSelection {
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
        registry
            .register_root_agent(&root, unix_ms())
            .expect("root meta");
        // 真实 spawn 路径:活动出口注入发生在 spawn_session_inprocess。
        registry.get_or_spawn(&root).expect("real spawn");
    }
    let loop_ = {
        let registry = tree.lock().expect("tree lock");
        registry.instances.get(&root).expect("spawned").loop_.clone()
    };

    // 回合 1:Running → Idle(200 stop 秒回;轮询以终态收口,seq 累计两迁)。
    loop_.send_input(input_for("活动快照第一回合")).expect("send");
    let mut idle_seen = false;
    for _ in 0..500 {
        let acts = service.root_directory().activities();
        if let Some(act) = acts.iter().find(|act| act.session_id == root)
            && act.state == qaqh_core_vocab::ActivityState::Idle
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

    // 回合 2:Running → Cancelling → Idle(取消落在 400ms 响应窗内)。
    loop_.send_input(input_for("第二回合开跑即取消")).expect("send 2");
    let mut running2 = false;
    for _ in 0..500 {
        let acts = service.root_directory().activities();
        if let Some(act) = acts.iter().find(|act| act.session_id == root)
            && act.state == qaqh_core_vocab::ActivityState::Running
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
            && act.state == qaqh_core_vocab::ActivityState::Cancelling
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
            && act.state == qaqh_core_vocab::ActivityState::Idle
            && act.seq > cancelling_seq
        {
            idle2 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(idle2, "回合 2 必须以 Idle 收口(seq > Cancelling)");

    // 同源断言:activities() 读数与 cells 单权威逐字段一致。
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

    // 卸载回收:实例摘除 + refresh_activity → cells 无残留(防长驻泄漏)。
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

// ── D1-1 子代理止血三连反证（ADR-0053 §2.3 · plan §D1-1.3） ────────────────

/// 止血 1 反证：子代理（有父）handoff 封箱后，`fork_handoff_successor` 的
/// 后继必须保持原 `parent_session_id`——不得叛逃为顶层 Main 会话逃逸
/// 沙箱并污染顶层列表。旧实现硬编码 `parent_session_id: None`，本用例必红。
#[tokio::test]
async fn subagent_handoff_successor_stays_under_parent() {
    install_stderr_logger();
    let _dir = tempfile::tempdir().expect("tempdir");
    let _env_guard = crate::test_env::ENV_LOCK.lock().await;
    let service = crate::test_env::isolated_service(&_env_guard);
    // fork 的 ensure_loaded 走真实 spawn：默认模型选择必须可解析。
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
            qaqh_profile::ModelDef::default(),
        )
        .await
        .expect("model");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_profile::ModelSelection {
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

    // 封箱子代理 + 种入真实封箱调用（fork_snapshot 的 fail-closed 读面）。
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

    // v4.12 P6-3：fork 本体已是原生 async（ensure_loaded / 文档投递都 await），
    // 直接调用——不再借阻塞池绕同步桥。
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

/// 止血 2 反证：已封箱（handoff）子会话的收口回合不得向父会话推送早熟
/// `Completed`（封箱回合无 Answer 块 → 空正文假完成 + wait_agent 假醒）。
/// 对照组：未封箱子会话的 Completed 照旧回传（自动回调支柱不破）。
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
            qaqh_profile::ModelDef::default(),
        )
        .await
        .expect("model");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_profile::ModelSelection {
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
    // 父循环带 retry=1 装配（dummy URL 必败,默认 5 次退避会拖垮收口窗）。
    let owner_p = service.owners.get_or_create(&parent);
    let manager_p = qaqh_workspace::registration::build_tool_manager(std::sync::Arc::new(
        qaqh_workspace::todo::MemoryTodoHost::default(),
    ));
    let port_p = std::sync::Arc::new(qaqh_agent_runtime::tool_job::WorkspaceToolPort::new(
        &parent,
        manager_p,
        qaqh_agent_runtime::tool_job::ToolPolicySnapshot::workspace_write(dir.path().join("ws")),
        owner_p.lifecycle(),
        std::sync::Arc::new(qaqh_process_tools::exec_session::ExecSessionManager::new()),
    ));
    let mut provider_p = qaqh_gate::ProviderConfig::chat(
        "http://127.0.0.1:1",
        "sk-test",
        "test-model",
        None,
        None,
        qaqh_types::ThinkingParamMode::OpenAi,
        qaqh_types::CacheTokenField::PromptCacheHitTokens,
        true,
        None,
    );
    provider_p.retry = Some(qaqh_types::RetrySpec { max_retries: 1, ..Default::default() });
    let parent_loop = qaqh_agent_runtime::session_loop::SessionLoop::new(
        &parent,
        owner_p,
        port_p,
        qaqh_agent_runtime::provider_job::ProviderRequestSpec::new(provider_p, 1024),
        dir.path().to_path_buf(),
    );
    let child_loop = assemble_loop_for_test(&service.owners, dir.path(), &child, &stop_url);
    // 终态通知经捕获端口手动路由（与 build_terminal_router 生产链路同构）。
    let notices: std::sync::Arc<std::sync::Mutex<Vec<qaqh_agent_runtime::session_loop::TurnTerminalNotice>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    child_loop.set_terminal_port({
        let notices = std::sync::Arc::clone(&notices);
        std::sync::Arc::new(move |notice| notices.lock().expect("notices").push(notice))
    });
    {
        let mut registry = tree.lock().expect("tree lock");
        registry
            .register_root_agent(&parent, unix_ms())
            .expect("root meta");
        registry
            .agent_catalog
            .register(AgentMetadata {
                root_session_id: parent.clone(),
                agent_id: child.clone(),
                agent_path: AgentPath::parse("/root/sub").expect("child path"),
                parent_agent_path: Some(AgentPath::root()),
                nickname: None,
                role: Some("sub".to_string()),
                created_at_ms: unix_ms(),
            })
            .expect("child catalog");
        registry.instances.insert(
            parent.clone(),
            AgentInstance {
                session_id: parent.clone(),
                loop_: std::sync::Arc::clone(&parent_loop),
            },
        );
    }

    // 对照组（未封箱）：Completed 回传 → 空闲父会话被唤醒开回合。
    child_loop
        .send_input(inter_agent_trigger(&parent, "msg-trig-1"))
        .expect("child trigger 1");
    wait_turn_settled(&child_loop).await;
    let notice = {
        let mut guard = notices.lock().expect("notices");
        let notice = guard.pop().expect("notice 1");
        assert!(
            matches!(notice.terminal, qaqh_core_vocab::TurnTerminal::Completed),
            "对照终态应为 Completed: {:?}",
            notice.terminal
        );
        notice
    };
    tree.lock().expect("tree lock").route_turn_terminal(notice);
    let mut delivered = false;
    for _ in 0..300 {
        if parent_loop.turn_inflight() {
            delivered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        delivered,
        "对照组:未封箱子会话 Completed 必须照常回传唤醒父会话(自动回调支柱)"
    );
    // 父回合收口(重试一次的失败收口在数秒内);延长轮询窗避开 4s 共享上限。
    for _ in 0..1500 {
        if !parent_loop.turn_inflight() && parent_loop.active_turn().is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !parent_loop.turn_inflight(),
        "对照组父回合必须先收口,再进入封箱组断言"
    );

    // 封箱组：mark sealed → 再一轮回合 → Completed 严禁早熟推送。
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
        assert!(matches!(notice.terminal, qaqh_core_vocab::TurnTerminal::Completed));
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

/// 止血 3 反证：空闲父会话存在非 Idle / 在飞子代时，`unload_idle_sessions`
/// 必须跳过本轮卸载——close 的 postorder 连坐不得 abandon() 仍在运行的
/// 子代理。旧实现只判父会话自身状态，本用例必红。
#[tokio::test]
async fn unload_idle_parent_with_running_child_skips_unload() {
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
    // 父循环先装配并等过 1s 阈值；子循环随后装配并进入长跑（首响应延迟）。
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
    registry
        .link_subagent(&parent, &child)
        .expect("link lineage");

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
        unloaded.is_empty(),
        "父会话存在在飞子代时严禁卸载(连坐强杀,旧实现必红): {unloaded:?}"
    );
    assert!(registry.instances.contains_key(&parent), "父会话仍在驻");
    assert!(registry.instances.contains_key(&child), "子代理未被强杀");

    // 收尾：子代理回合落定后双侧闲置，恢复既有卸载语义（不回退）。
    wait_turn_settled(&child_loop).await;
    for _ in 0..400 {
        let all_idle = [&parent, &child].iter().all(|id| {
            registry
                .instances
                .get(*id)
                .is_some_and(|instance| {
                    instance.loop_.activity_state() == qaqh_core_vocab::ActivityState::Idle
                        && instance.loop_.idle_secs() >= 1
                })
        });
        if all_idle {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let unloaded = registry.unload_idle_sessions(1);
    assert_eq!(
        unloaded.len(),
        2,
        "双侧闲置后各自达到阈值,均可卸载(恢复既有语义): {unloaded:?}"
    );
    assert!(
        registry.instances.get(&parent).is_none()
            && registry.instances.get(&child).is_none(),
        "闲置父会话与子代全部回收(close 连坐对闲置子代仍是正确行为)"
    );
}

/// 回归反证（2026-11-30，v4.12 P6-3 复述）：`handoff_fork_schedule::
/// schedule_after_terminal` 在 `tokio::spawn`（Tokio worker 线程）里调度后继
/// fork 时必须不 panic 且把 `handoff-doc:` 投递出去。v4.12 之前 `ensure_loaded`
/// 经 `RootHandle::request` 的同步阻塞桥回跳，worker 上会当场 panic（Cannot
/// start a runtime from within a runtime），留下空后继行且永不投递。P6-3 把该
/// 桥物理拆除、端口全改原生 `.await` 后本路径已无阻塞跳床，本用例守护「不
/// 回归到同步桥」。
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
            qaqh_profile::ModelDef::default(),
        )
        .await
        .expect("model");
    revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_profile::ModelSelection {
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

    // 等待 SessionLoop 把首条 handoff-doc 回合及输入块落库。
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
        if let qaqh_ringing_v3::SessionEvent::HandoffSealed {
            sealed_session_id,
            successor_session_id,
            ..
        } = event.event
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

    // 清理本用例挂入共享 isolated_service 的根树，避免污染后续复用单实例的测试。
    let _ = directory.unload_tree_of(&successor).await;
}
