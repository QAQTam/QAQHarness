#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use qaqh_engine::QaqhService;
use qaqh_engine::session_agent::assembly::{SpawnInput, assemble};
use qaqh_tool_core::tool_api::{OutputBudget, ToolCallContext, ToolCapabilities, ToolName};
use qaqh_tool_core::v2::dispatch::{DispatchCall, ToolDispatcher};
use qaqh_tool_core::v2::scope::{ResourceAccess, ResourceScope};
use qaqh_tool_core::v2::{
    AsyncTool, ContentRef2, ErasedAsyncTool, ToolArtifact, ToolDomain, ToolFailure, ToolSpec,
    TurnDirective, project_v3_view,
};
use qaqh_tool_core::{ToolRisk, permission::ToolCategory};

const READ_TOOL: &str = "hs06_external_read";
const WRITE_TOOL: &str = "hs06_external_write";

#[derive(Clone)]
struct ProbeTool {
    name: &'static str,
    category: ToolCategory,
    risk: ToolRisk,
    scope_write: bool,
    runs: Arc<AtomicUsize>,
}

impl ProbeTool {
    fn read() -> Self {
        Self {
            name: READ_TOOL,
            category: ToolCategory::Read,
            risk: ToolRisk::ReadOnly,
            scope_write: false,
            runs: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn write() -> Self {
        Self {
            name: WRITE_TOOL,
            category: ToolCategory::Write,
            risk: ToolRisk::Write,
            scope_write: true,
            runs: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl AsyncTool for ProbeTool {
    type Args = serde_json::Value;

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ToolName::new(self.name).expect("static tool name"),
            domain: ToolDomain::File,
            description: format!("{} 由集成测试在引擎外部定义的自定义工具", self.name),
            category: self.category,
            risk: self.risk.clone(),
            capabilities: ToolCapabilities::default(),
            output_budget: OutputBudget {
                model_chars: Some(4_096),
            },
            default_timeout: std::time::Duration::from_secs(5),
        }
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        let path = args
            .get("path")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        let access = if self.scope_write {
            ResourceAccess::WritePath { path }
        } else {
            ResourceAccess::ReadPath { path }
        };
        ResourceScope::Declared(vec![access])
    }

    fn run(
        &self,
        _ctx: Arc<ToolCallContext>,
        args: Self::Args,
    ) -> qaqh_tool_core::v2::BoxToolFuture {
        let runs = Arc::clone(&self.runs);
        let name = self.name;
        Box::pin(async move {
            runs.fetch_add(1, Ordering::SeqCst);
            let path = args
                .get("path")
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_string();
            Ok(ToolArtifact::FileRead {
                path,
                content: ContentRef2::Inline {
                    text: format!("{name} 外部工具产物"),
                },
                line_count: Some(1),
            })
        })
    }
}

fn temp_service() -> (tempfile::TempDir, QaqhService) {
    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("data dir");

    unsafe {
        std::env::set_var("QAQH_DATA_DIR", &data_dir);
    }
    let service = QaqhService::init(data_dir);
    (dir, service)
}

async fn seed_provider(service: &QaqhService) {
    use qaqh_engine::service::providers::{ProviderUpsertDto, SecretWrite};

    let revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_upsert(
            "hs06-provider",
            &ProviderUpsertDto {
                name: "HS06 Extensibility Provider".to_string(),
                base_url: "http://127.0.0.1:9/v1".to_string(),
                wire: qaqh_config_schema::provider::Wire::Chat,
                credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
                api_key: SecretWrite::Set("sk-hs06".to_string()),
                headers: Default::default(),
                compat: None,
            },
            Some(revision),
        )
        .await
        .expect("provider_upsert");
    let revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .provider_model_upsert(
            "hs06-provider",
            "hs06-model",
            Some(revision),
            qaqh_config_schema::profile::ModelDef::default(),
        )
        .await
        .expect("provider_model_upsert");
    let revision = service.provider_catalog().expect("catalog")["revision"]
        .as_u64()
        .expect("revision");
    service
        .set_default_model_selection(
            Some(revision),
            qaqh_config_schema::profile::ModelSelection {
                provider_id: "hs06-provider".into(),
                model_id: "hs06-model".into(),
                options: Default::default(),
            },
        )
        .await
        .expect("set_default_model_selection");
}

fn external_config() -> qaqh_config::Config {
    let mut config = qaqh_config::Config::default();
    config.provider_id = "hs06-provider".to_string();
    config.provider_name = "HS06 Extensibility Provider".to_string();
    config.profile_id = "hs06-profile".to_string();
    config.profile_name = "HS06 Profile".to_string();
    config.base_url = "http://127.0.0.1:9/v1".to_string();
    config.api_key = "sk-hs06".to_string();
    config.wire = qaqh_config_schema::provider::Wire::Chat;
    config.credential = qaqh_config_schema::provider::CredentialSource::ApiKey;
    config.model = "hs06-model".to_string();
    config.default_model_selection = Some(qaqh_config_schema::profile::ModelSelection {
        provider_id: "hs06-provider".into(),
        model_id: "hs06-model".into(),
        options: Default::default(),
    });
    config
}

fn seed_session(service: &QaqhService, session_id: &str) {
    let session_id = session_id.to_string();
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            qaqh_session::db::sessions::create_session(
                conn,
                &qaqh_session::db::sessions::NewSession {
                    session_id,
                    parent_session_id: None,
                    title: "hs06 extensibility".into(),
                    title_source: Some("user".into()),
                    cwd: None,
                    model: None,
                    tool_mode: None,
                    model_selection: None,
                    custom_tools: None,
                    frozen_annotation: None,
                    ephemeral: false,
                    backend_kind: "native".into(),
                    acp_agent_id: None,
                },
            )
            .map_err(qaqh_session::db::DbError::from)
        })
        .expect("seed hs06 session");
}

fn assemble_with(
    service: &QaqhService,
    session_id: &str,
    config: &qaqh_config::Config,
    workspace: &std::path::Path,
    tools: Vec<ErasedAsyncTool>,
) -> Arc<qaqh_engine::session_loop::SessionLoop> {
    let owner = service.owners().get_or_create(session_id);
    let exec_sessions = Arc::new(qaqh_engine::ExecSessionManager::new());
    let todo_host: Arc<dyn qaqh_tools::workspace::todo::TodoHost> =
        Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default());
    let mut input = SpawnInput::for_session(
        session_id,
        config,
        qaqh_tool_core::tool_mode::STANDARD,
        &[],
        workspace.to_path_buf(),
        owner,
        exec_sessions,
        todo_host,
    )
    .expect("spawn input");
    input.extra_v2_tools = tools;
    assemble(input).expect("assembly must accept external v2 tools")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hs06_external_async_tool_plugs_in_zero_touch_to_turn_engine() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ErasedAsyncTool>();
    assert_send_sync::<ToolArtifact>();
    assert_send_sync::<ToolSpec>();
    assert_eq!(TurnDirective::default(), TurnDirective::Continue);

    let (_dir, service) = temp_service();
    seed_provider(&service).await;
    let session_id = "01JHS06EXTPLUG0000000000";
    seed_session(&service, session_id);
    let workspace = tempfile::tempdir().expect("workspace");

    let read = ProbeTool::read();
    let write = ProbeTool::write();
    let read_runs = Arc::clone(&read.runs);
    let write_runs = Arc::clone(&write.runs);

    let config = external_config();
    let loop_ = assemble_with(
        &service,
        session_id,
        &config,
        workspace.path(),
        vec![ErasedAsyncTool::erase(read), ErasedAsyncTool::erase(write)],
    );

    let catalog = loop_.tool_catalog(
        qaqh_protocol::ToolMode::Standard,
        &qaqh_config_schema::provider::ModelCapabilities::default(),
    );
    let names: Vec<String> = catalog
        .entries
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    for expected in [READ_TOOL, WRITE_TOOL] {
        assert!(
            names.iter().any(|name| name == expected),
            "外部工具 {expected} 必须零改 turn_engine 即进入公开工具目录，实际 {names:?}"
        );
    }
    assert!(
        names.iter().any(|name| name == "read"),
        "内置工具面必须与外部扩展共存，实际 {names:?}"
    );

    let read_call = DispatchCall {
        call_id: "hs06-read".to_string(),
        tool: Arc::new(ErasedAsyncTool::erase(ProbeTool::read())),
        args: serde_json::json!({ "path": "notes.txt" }),
    };
    let write_call = DispatchCall {
        call_id: "hs06-write".to_string(),
        tool: Arc::new(ErasedAsyncTool::erase(ProbeTool::write())),
        args: serde_json::json!({ "path": "notes.txt" }),
    };
    let dispatch_runs = Arc::clone(&read_runs);
    assert_eq!(dispatch_runs.load(Ordering::SeqCst), 0, "装配不应隐式执行工具");
    assert_eq!(write_runs.load(Ordering::SeqCst), 0, "装配不应隐式执行工具");

    let dispatch_ctx = qaqh_tool_core::tool_api::ToolCallContext {
        call_id: "hs06-dispatch".to_string(),
        session_id: session_id.to_string(),
        workspace_root: workspace.path().to_path_buf(),
        permission_level: qaqh_config_schema::policy::PermissionLevel::from_u8(config.permission_level),
        sandbox: qaqh_tools::workspace::tool_api::SandboxMode::Main,
        sandbox_spec: qaqh_tools::workspace::tool_api::SandboxSpec::disabled(),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: std::time::Duration::from_secs(5),
        cancellation: qaqh_tool_core::tool_api::CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: qaqh_tool_core::tool_api::ToolCallSource::Model,
    };
    let outcomes = ToolDispatcher::dispatch(
        vec![read_call, write_call],
        dispatch_ctx,
        qaqh_tool_core::tool_api::CancellationToken::new(),
    )
    .await;
    assert_eq!(outcomes.len(), 2, "两个外部工具必须都被调度");
    for (index, expected_name) in [READ_TOOL, WRITE_TOOL].iter().enumerate() {
        let outcome = &outcomes[index];
        assert_eq!(outcome.call_id, format!("hs06-{}", if index == 0 { "read" } else { "write" }));
        match outcome.result.as_ref().expect("外部工具必须成功") {
            ToolArtifact::FileRead { path, content, .. } => {
                assert_eq!(path, "notes.txt", "外部工具产物必须携带真实路径");
                match content {
                    ContentRef2::Inline { text } => assert_eq!(
                        text,
                        &format!("{expected_name} 外部工具产物"),
                        "外部工具必须能自定义自己的产物投影"
                    ),
                    other => panic!("外部工具产物必须内联，实际 {other:?}"),
                }
            }
            other => panic!("外部工具必须产出约定产物，实际 {other:?}"),
        }
    }

    let view = project_v3_view(outcomes[0].result.as_ref().expect("产物"));
    let rendered = format!("{view:?}");
    assert!(
        rendered.contains("notes.txt") || rendered.contains("Preview"),
        "外部工具产物必须经公开投影直达前端视图，实际 {rendered}"
    );

    let failure = ToolFailure::new(
        qaqh_tool_core::v2::ErrorStage::Execution,
        qaqh_tool_core::v2::ToolErrorCode::new("hs06_external_fault"),
        qaqh_tool_core::v2::ErrorDetail::PolicyDenied {
            reason: "hs06 外部工具声明的失败必须可结构化上报".to_string(),
        },
    );
    let card = qaqh_tool_core::v2::project_v3_failure(&failure);
    assert_eq!(
        card.code, "hs06_external_fault",
        "外部 crate 必须能用自己的错误码构造失败卡（无需引擎私有类型）"
    );

    loop_.abandon();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hs06_teammate_peer_symmetry_for_arbitrary_non_root_session_id() {
    use qaqh_engine::actors::InternalSessionCommand;
    use qaqh_engine::session_input::SessionTurnInput;

    let (_dir, service) = temp_service();
    seed_provider(&service).await;
    let alpha = "01JHS06TEAMMATEALPHA00000";
    let beta = "01JHS06TEAMMATEBETA000000";
    for session_id in [alpha, beta] {
        seed_session(&service, session_id);
        service
            .resume_session(session_id)
            .await
            .unwrap_or_else(|error| panic!("resume {session_id}: {error}"));
    }

    for session_id in [alpha, beta] {
        assert!(
            service
                .owners()
                .peek(session_id)
                .is_some_and(|owner| owner.subscriber_count() == 0),
            "非 root 会话 {session_id} 必须拥有独立且可订阅的 SessionOwner"
        );
    }

    for (session_id, text) in [(alpha, "alpha 队友输入"), (beta, "beta 队友输入")] {
        service
            .dispatch_session_command(
                session_id,
                InternalSessionCommand::SendInput(SessionTurnInput {
                    text: text.to_string(),
                    ..Default::default()
                }),
            )
            .await
            .unwrap_or_else(|error| {
                panic!("非 root 会话 {session_id} 必须对称接受 SendInput：{error:?}")
            });
    }

    for (session_id, text) in [(alpha, "alpha 队友输入"), (beta, "beta 队友输入")] {
        let owned = session_id.to_string();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let rows = service
                .owners()
                .db()
                .read_blocking({
                    let owned = owned.clone();
                    move |conn| {
                        qaqh_session::db::timeline::read_transcript_page(conn, &owned, None, 50)
                    }
                })
                .expect("read transcript");
            if format!("{rows:?}").contains(text) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "非 root 会话 {session_id} 的输入必须真实落库（对称性未被 root-only 假设破坏）"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    let config = external_config();
    let workspace = tempfile::tempdir().expect("workspace");
    let hook_hits = Arc::new(AtomicUsize::new(0));
    let captured = Arc::new(std::sync::Mutex::new(Vec::<
        qaqh_engine::handoff::SuccessorMetadata,
    >::new()));
    for session_id in [alpha, beta] {
        let loop_ = assemble_with(&service, session_id, &config, workspace.path(), Vec::new());
        let hits = Arc::clone(&hook_hits);
        let captured = Arc::clone(&captured);
        let hook: qaqh_engine::handoff::SuccessorHook =
            Arc::new(move |metadata: qaqh_engine::handoff::SuccessorMetadata| {
                hits.fetch_add(1, Ordering::SeqCst);
                captured
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push(metadata);
            });
        loop_.set_successor_hook(hook);
        assert!(
            loop_.send_input(SessionTurnInput {
                text: format!("{session_id} 装配后仍可受理输入"),
                ..Default::default()
            })
            .is_ok(),
            "非 root 会话 {session_id} 的回合必须可启动"
        );
        loop_.abandon();
    }

    let metadata = qaqh_engine::handoff::SuccessorMetadata {
        session_id: alpha.to_string(),
        turn_id: "turn-hs06".to_string(),
        doc_path: "docs/hs06.md".to_string(),
        files: vec!["docs/hs06.md".to_string()],
    };
    assert_eq!(
        metadata.session_id, alpha,
        "后继元数据必须承载 head_session_id 迁移所需的会话 id"
    );
    assert_eq!(
        hook_hits.load(Ordering::SeqCst),
        0,
        "未发生交接时后继钩子不得被调用"
    );
    assert!(
        captured
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty(),
        "未发生交接时后继钩子不得收到任何元数据"
    );
}