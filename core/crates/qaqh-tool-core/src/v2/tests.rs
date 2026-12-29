
use std::sync::Arc;
use std::time::Duration;

use super::artifact::{
    extern_text_if_large, project_audit, project_model, ContentRef2,
    FoldPolicy, InMemoryBlobStore, ToolArtifact,
};
use super::artifact_view::project_v3_view;
use super::failure::{
    project_model_failure, project_v3_failure, ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure,
    V3ToolFailure,
};
use super::registry::{DiagnosticSeverity, EffectiveToolPolicy, NativeToolRegistry};
use super::scope::{OpaqueBoundary, ResourceScope};
use super::spec::{AsyncTool, ErasedAsyncTool, ToolDomain};
use crate::tool_api::{
    OutputBudget, ToolCallContext, ToolCapabilities, ToolName,
};
use crate::{ToolRisk, permission::ToolCategory};

pub(crate) fn stub_context() -> ToolCallContext {
    ToolCallContext {
        call_id: "call-v2-test".to_string(),
        session_id: "session-v2-test".to_string(),
        workspace_root: std::path::PathBuf::from("/tmp/qaqh-tool-core-v2"),
        permission_level: qaqh_config_schema::policy::PermissionLevel::WorkspaceWrite,
        sandbox: crate::tool_api::SandboxMode::Main,
        sandbox_spec: crate::tool_api::SandboxSpec::disabled(),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(5),
        cancellation: crate::tool_api::CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: crate::tool_api::ToolCallSource::Model,
    }
}

#[test]
fn big_payload_blobs_and_model_projection_carries_continuation_hint() {
    let store = InMemoryBlobStore::default();
    let big = "x".repeat(20 * 1024);
    let content = extern_text_if_large(big.clone(), &store).expect("blob put");
    let ContentRef2::Blob { hash, len } = &content else {
        panic!("20 KiB payload must be externalized");
    };
    assert_eq!(*len, 20 * 1024);

    assert_eq!(*hash, qaqh_protocol::ContentHash::from_bytes(
        qaqh_config_schema::sha256_bytes(big.as_bytes())
    ));

    let artifact = ToolArtifact::FileRead {
        path: "big.txt".to_string(),
        content: content.clone(),
        line_count: Some(1),
    };

    let model = project_model(
        &artifact,
        &OutputBudget::default(),
        &FoldPolicy::default(),
    );
    assert!(model.text.contains("externalized"), "{}", model.text);
    assert!(matches!(
        model.continuation,
        Some(super::artifact::Continuation::FetchBlob { .. })
    ));

    let v3 = project_v3_view(&artifact);
    let super::artifact_view::V3ToolView::FileRead { content: v3_content, .. } = &v3 else {
        panic!("v3 view kind must mirror the artifact");
    };
    assert_eq!(v3_content, &content);

    let audit = project_audit(&artifact);
    assert_eq!(audit.blobs.len(), 1);
    assert_eq!(audit.total_bytes, 20 * 1024);

    let small = extern_text_if_large("tiny".to_string(), &store).expect("inline");
    assert!(matches!(small, ContentRef2::Inline { .. }));
}

#[test]
fn model_failure_projection_never_leaks_internal_cause_chain() {
    let failure = ToolFailure::new(
        ErrorStage::Execution,
        ToolErrorCode::io_fault(),
        ErrorDetail::IoFault {
            reason: "read failed".to_string(),
        },
    )
    .with_cause("os error 13: /home/qaqtam/.config/qaqh/secrets.toml")
    .with_cause("token=sk-secret-token-value");
    let model = project_model_failure(&failure);
    let serialized = serde_json::to_string(&model).expect("model view serializable");
    assert!(
        !serialized.contains("sk-secret-token-value"),
        "model view must not contain internal cause chain"
    );
    assert!(
        !serialized.contains("secrets.toml"),
        "model view must not contain host paths"
    );

    let audit_text = failure.audit_text();
    assert!(audit_text.contains("sk-secret-token-value"));
    assert!(audit_text.contains("os error 13"));
}

#[test]
fn opaque_scope_forces_exclusive_scheduling() {
    let scope = ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
        workdir: "/tmp".to_string(),
    });
    assert!(scope.requires_exclusive());

    let declared = ResourceScope::Declared(vec![super::scope::ResourceAccess::WritePath {
        path: "a.txt".to_string(),
    }]);
    assert!(!declared.requires_exclusive());
    assert!(ResourceScope::None.declared().is_empty());
}

#[test]
fn frozen_surface_rejects_retired_tool_names_fail_closed() {
    let registry = NativeToolRegistry::build(vec![super::spec::tests::stub_tool_named("read")])
        .expect("registry");
    let surface =
        EffectiveToolPolicy::allow_list(vec!["journal".to_string()]).freeze(&registry);
    assert!(surface.is_empty());
    assert!(!surface.is_allowed("journal"));
    assert_eq!(surface.diagnostics().len(), 1);
    assert_eq!(surface.diagnostics()[0].severity, DiagnosticSeverity::Error);
}

#[test]
fn projections_roundtrip_through_postcard_without_json_values() {
    let store = InMemoryBlobStore::default();
    let artifact = ToolArtifact::External {
        server: "ext".to_string(),
        tool: "query".to_string(),
        payload: extern_text_if_large("{\"k\": 1}".to_string(), &store).expect("payload"),
        preview: "{\"k\": 1}".to_string(),
        images: Vec::new(),
    };
    let v3 = project_v3_view(&artifact);
    let audit = project_audit(&artifact);
    let failure = ToolFailure::new(
        ErrorStage::Policy,
        ToolErrorCode::policy_denied(),
        ErrorDetail::PolicyDenied {
            reason: "not allowlisted".to_string(),
        },
    );
    let model_failure = project_model_failure(&failure);

    for bytes in [
        postcard::to_stdvec(&v3).expect("v3 view postcard"),
        postcard::to_stdvec(&audit).expect("audit facts postcard"),
        postcard::to_stdvec(&failure).expect("failure postcard"),
        postcard::to_stdvec(&model_failure).expect("model failure postcard"),
    ] {
        assert!(!bytes.is_empty());
    }

    let decoded: super::artifact_view::V3ToolView =
        postcard::from_bytes(&postcard::to_stdvec(&v3).unwrap()).expect("roundtrip");
    assert_eq!(decoded, v3);

    let with_pixels = ToolArtifact::External {
        server: "cua-driver".to_string(),
        tool: "screenshot".to_string(),
        payload: ContentRef2::Inline {
            text: "desktop".to_string(),
        },
        preview: "desktop".to_string(),
        images: vec![crate::ToolImage {
            mime_type: "image/png".to_string(),
            data: "PIXELS_NOT_ON_WIRE".to_string(),
        }],
    };
    let view_bytes = postcard::to_stdvec(&project_v3_view(&with_pixels)).expect("view");
    assert!(
        !view_bytes
            .windows(18)
            .any(|window| window == b"PIXELS_NOT_ON_WIRE"),
        "MCP pixels must stay off the postcard tool view"
    );
}

#[tokio::test]
async fn erased_tool_runs_end_to_end_in_memory() {
    struct EchoTool;
    impl AsyncTool for EchoTool {
        type Args = EchoArgs;
        fn spec(&self) -> super::spec::ToolSpec {
            super::spec::ToolSpec {
                name: ToolName::new("echo").expect("valid"),
                domain: ToolDomain::ControlPlane,
                description: "echo stub".to_string(),
                category: ToolCategory::Read,
                risk: ToolRisk::ReadOnly,
                capabilities: ToolCapabilities::default(),
                output_budget: OutputBudget::default(),
                default_timeout: Duration::from_secs(1),
            }
        }
        fn resources(&self, _args: &Self::Args) -> ResourceScope {
            ResourceScope::None
        }
        fn run(&self, _ctx: Arc<ToolCallContext>, args: Self::Args) -> super::spec::BoxToolFuture {
            Box::pin(async move {
                Ok(ToolArtifact::ControlAck {
                    tool: "echo".to_string(),
                    message: args.text,
                })
            })
        }
    }
    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct EchoArgs {
        text: String,
    }

    let tool = ErasedAsyncTool::erase(EchoTool);
    let future = tool
        .run(
            Arc::new(stub_context()),
            &serde_json::json!({ "text": "hello v2" }),
        )
        .expect("decode must pass");
    let artifact = future.await.expect("run must succeed");
    let super::artifact::ToolArtifact::ControlAck { message, .. } = &artifact else {
        panic!("stub yields ControlAck");
    };
    assert_eq!(message, "hello v2");

    assert_eq!(tool.spec().name.as_str(), "echo");
    assert_eq!(tool.spec().domain_name(), "control_plane");
}

#[test]
fn project_model_preserves_actionable_facts_across_domains_and_respects_budget() {
    let budget = OutputBudget::default();
    let fold = FoldPolicy::default();

    let hits = ToolArtifact::SearchHits {
        query: "fn foo".to_string(),
        hits: vec![
            super::artifact::SearchHit {
                path: "src/lib.rs".to_string(),
                line: Some(41),
                excerpt: "// before".to_string(),
                is_context: true,
            },
            super::artifact::SearchHit {
                path: "src/lib.rs".to_string(),
                line: Some(42),
                excerpt: "pub fn foo() {}".to_string(),
                is_context: false,
            },
        ],
        total_matches: Some(1),
        meta: super::artifact::SearchOutcomeMeta::default(),
    };
    let hits_out = project_model(&hits, &budget, &fold);
    assert!(hits_out.text.contains("src/lib.rs-41- // before"), "{}", hits_out.text);
    assert!(hits_out.text.contains("src/lib.rs:42: pub fn foo() {}"), "{}", hits_out.text);
    assert!(!hits_out.text.contains("truncated"), "{}", hits_out.text);

    let web = ToolArtifact::WebDocument {
        url: "https://example.test/doc".to_string(),
        content: ContentRef2::Inline {
            text: "page body line".to_string(),
        },
    };
    let web_out = project_model(&web, &budget, &fold);
    assert!(web_out.text.contains("https://example.test/doc"));
    assert!(web_out.text.contains("page body line"));

    let mcp = ToolArtifact::McpCatalog {
        servers: vec![super::artifact::McpServerCatalog {
            server: "docs".to_string(),
            tools: vec![super::artifact::McpToolInfo {
                name: "search".to_string(),
                description: "Search docs".to_string(),
                params: Some("{query*: string, limit?: integer}".to_string()),
            }],
        }],
    };
    let mcp_out = project_model(&mcp, &budget, &fold);
    assert!(mcp_out.text.contains("docs/search {query*: string, limit?: integer}: Search docs"));

    let skills = ToolArtifact::SkillListing {
        names: vec!["qaqh-ask".to_string()],
        resources: vec![],
        entries: vec!["- qaqh-ask (bundled): Ask grammar".to_string()],
    };
    let skills_out = project_model(&skills, &budget, &fold);
    assert!(skills_out.text.contains("qaqh-ask (bundled): Ask grammar"));

    let todos = ToolArtifact::TodoSnapshot {
        items: vec![
            super::artifact::TodoItemView {
                id: "01".into(),
                status: super::artifact::TodoStatus::InProgress,
                title: "fix project_model".to_string(),
                description: "keep full items".to_string(),
                evidence: None,
                owner: None,
            },
            super::artifact::TodoItemView {
                id: "02".into(),
                status: super::artifact::TodoStatus::Completed,
                title: "freeze contracts".to_string(),
                description: String::new(),
                evidence: None,
                owner: None,
            },
        ],
    };
    let todos_out = project_model(&todos, &budget, &fold);
    assert!(todos_out.text.contains("- 01 [~] fix project_model | keep full items"));
    assert!(todos_out.text.contains("- 02 [x] freeze contracts"));

    let tight_budget = OutputBudget {
        model_chars: Some(24),
        ..OutputBudget::default()
    };
    let folded_web = project_model(&web, &tight_budget, &fold);
    assert!(folded_web.text.chars().count() <= 24);
    assert!(folded_web.continuation.is_some());
}

#[test]
fn model_failure_text_excludes_internal_cause_chain() {
    let failure = ToolFailure::new(
        ErrorStage::Execution,
        ToolErrorCode::io_fault(),
        ErrorDetail::IoFault {
            reason: "upstream failed".to_string(),
        },
    )
    .with_hint("retry later")
    .with_cause("secret_token=sk-leak");
    let text = project_model_failure(&failure).model_text();
    assert!(!text.contains("sk-leak"), "{text}");
    assert!(text.contains("code=io_fault"), "{text}");
    assert!(text.contains("Hint: retry later"), "{text}");
}

fn leaking_failure() -> ToolFailure {
    ToolFailure::new(
        ErrorStage::Policy,
        ToolErrorCode::policy_denied(),
        ErrorDetail::PolicyDenied {
            reason: "path not allowlisted".into(),
        },
    )
    .as_retryable()
    .with_hint("add the path to the allowlist")
    .with_cause("SECRET_TOKEN")
}

#[test]
fn tool_failure_view_struct_has_no_internal_cause_field() {
    let failure = leaking_failure();
    let card: V3ToolFailure = project_v3_failure(&failure);
    let json = serde_json::to_string(&card).expect("serialize V3ToolFailure");
    assert!(
        !json.contains("internal_cause_chain"),
        "脱敏错误卡物理不含审计面字段: {json}"
    );
    assert!(!json.contains("SECRET_TOKEN"), "内部原因链不得外泄: {json}");
    for field in ["stage", "code", "retryable", "summary", "recovery_hint"] {
        assert!(json.contains(field), "脱敏错误卡缺少字段 {field}: {json}");
    }
}

#[test]
fn project_v3_failure_strips_internal_causes() {
    let card = project_v3_failure(&leaking_failure());
    assert_eq!(card.stage, "policy");
    assert_eq!(card.code, "policy_denied");
    assert!(card.retryable);
    assert_eq!(
        card.recovery_hint.as_deref(),
        Some("add the path to the allowlist")
    );
    assert!(
        !card.summary.contains("SECRET_TOKEN"),
        "summary 不得携带内部原因链: {}",
        card.summary
    );
    assert!(
        card.summary.contains("path not allowlisted"),
        "summary 必须保留脱敏明细: {}",
        card.summary
    );
}

fn assert_snake_case(json: &str, snake_tag: &str, pascal_variant: &str) {
    assert!(
        json.contains(&format!("\"{snake_tag}\"")),
        "期望 snake_case tag `{snake_tag}`: {json}"
    );
    assert!(
        !json.contains(pascal_variant),
        "禁止 PascalCase 变体名 `{pascal_variant}` 残留: {json}"
    );
}

#[test]
fn json_face_vocab_enums_are_snake_case() {
    use qaqh_protocol::*;
    use serde_json::to_string;

    assert_snake_case(&to_string(&ActivityState::WaitingUser).unwrap(), "waiting_user", "WaitingUser");
    assert_snake_case(&to_string(&ActivityState::Running).unwrap(), "running", "Running");
    assert_snake_case(&to_string(&TurnTerminal::Completed).unwrap(), "completed", "Completed");
    assert_snake_case(
        &to_string(&TurnTerminal::Cancelled { code: "turn_cancelled".into() }).unwrap(),
        "cancelled",
        "Cancelled",
    );
    assert_snake_case(
        &to_string(&ContentRef::Inline { text: "x".into() }).unwrap(),
        "inline",
        "Inline",
    );
    assert_snake_case(
        &to_string(&ContentRef::Blob { hash: ContentHash::from_bytes([0u8; 32]), len: 1 }).unwrap(),
        "blob",
        "Blob",
    );
    assert_snake_case(&to_string(&PermissionGrantScope::Persistent).unwrap(), "persistent", "Persistent");
    assert_snake_case(&to_string(&GoalStatus::UsageLimited).unwrap(), "usage_limited", "UsageLimited");
    assert_snake_case(&to_string(&TurnPhase::WaitingUser).unwrap(), "waiting_user", "WaitingUser");
    assert_snake_case(&to_string(&CredentialSource::ChatgptPlan).unwrap(), "chatgpt_plan", "ChatgptPlan");
    assert_snake_case(&to_string(&ExecOutputSource::Stderr).unwrap(), "stderr", "Stderr");
    assert_snake_case(&to_string(&InteractionEndStatus::Resolved).unwrap(), "resolved", "Resolved");
    assert_snake_case(&to_string(&HookRunStatus::Succeeded).unwrap(), "succeeded", "Succeeded");
    assert_snake_case(&to_string(&ProviderFinish::MaxTokens).unwrap(), "max_tokens", "MaxTokens");
    assert_snake_case(&to_string(&AssistantBlockKind::Reasoning).unwrap(), "reasoning", "Reasoning");
    assert_snake_case(
        &to_string(&PermissionDecisionKind::ApprovedForSession).unwrap(),
        "approved_for_session",
        "ApprovedForSession",
    );
    assert_snake_case(&to_string(&ActorKind::Subagent).unwrap(), "subagent", "Subagent");
    assert_snake_case(
        &to_string(&InterAgentDelivery::Trigger).unwrap(),
        "trigger",
        "Trigger",
    );
    assert_snake_case(&to_string(&InterAgentDelivery::Queue).unwrap(), "queue", "Queue");
    assert_snake_case(&to_string(&TitleSource::Auto).unwrap(), "auto", "Auto");
    assert_snake_case(&to_string(&TodoStatus::InProgress).unwrap(), "in_progress", "InProgress");

    assert_snake_case(&to_string(&ExecSessionState::TimedOut).unwrap(), "timed_out", "TimedOut");
    assert_snake_case(&to_string(&ExecStopReason::TurnCancelled).unwrap(), "turn_cancelled", "TurnCancelled");

    assert_snake_case(&to_string(&ToolGroup::Exec).unwrap(), "exec", "Exec");
    assert_snake_case(&to_string(&ToolRiskLevel::ReadOnly).unwrap(), "read_only", "ReadOnly");
    assert_snake_case(&to_string(&ToolConcurrency::Parallel).unwrap(), "parallel", "Parallel");
    assert_snake_case(&to_string(&ToolOrigin::DynamicMcp { server: "srv".into() }).unwrap(), "dynamic_mcp", "DynamicMcp");
    assert_snake_case(
        &to_string(&ToolAvailability::Unavailable { reason: ToolUnavailableReason::ExcludedByToolMode }).unwrap(),
        "unavailable",
        "Unavailable",
    );
    assert_snake_case(
        &to_string(&ToolUnavailableReason::ModelLacksToolCalls).unwrap(),
        "model_lacks_tool_calls",
        "ModelLacksToolCalls",
    );

    assert_snake_case(&to_string(&ToolMode::Standard).unwrap(), "standard", "Standard");

    assert_snake_case(&to_string(&InterAgentActor::User).unwrap(), "user", "User");
    assert_snake_case(
        &to_string(&SubagentTerminalKind::Completed).unwrap(),
        "completed",
        "Completed",
    );
}

#[test]
fn exec_output_preserves_head_and_tail_within_budget_and_handles_empty() {
    let fold = FoldPolicy::default();
    let budget = OutputBudget {
        model_chars: Some(200),
        ..OutputBudget::default()
    };
    let head = "START_CMD\n";
    let middle = "compiling crate ...\n".repeat(40);
    let tail = "\nerror[E0308]: mismatched types\nSummary: FAILED\n";
    let full = format!("{head}{middle}{tail}");

    let artifact = ToolArtifact::ExecOutput {
        exit_code: Some(101),
        output: ContentRef2::Inline { text: full },
        exec_session_id: Some("execs_01TEST".to_string()),
        yielded: false,
        log_path: Some("/tmp/execs_01TEST.log".to_string()),
        line_count: None,
        output_bytes: None,
    };
    let projected = project_model(&artifact, &budget, &fold);
    assert!(projected.continuation.is_some());
    assert!(
        projected.text.starts_with("[exec] exit=101\n"),
        "completed exec output must omit session id: {}",
        projected.text
    );
    assert!(projected.text.contains("START_CMD"), "{}", projected.text);
    assert!(projected.text.contains("error[E0308]"), "{}", projected.text);
    assert!(projected.text.contains("Summary: FAILED"), "{}", projected.text);
    assert!(projected.text.contains("chars / "), "{}", projected.text);
    assert!(projected.text.contains("/tmp/execs_01TEST.log"), "{}", projected.text);
    let body = projected.text.split_once('\n').map(|(_, b)| b).unwrap_or("");
    assert!(body.chars().count() <= 200, "body chars {} > 200", body.chars().count());

    let running_empty = ToolArtifact::ExecOutput {
        exit_code: None,
        output: ContentRef2::Inline { text: String::new() },
        exec_session_id: Some("execs_01TEST".to_string()),
        yielded: true,
        log_path: None,
        line_count: None,
        output_bytes: None,
    };
    let running_out = project_model(&running_empty, &budget, &fold);
    assert_eq!(running_out.text, "[exec] running session=execs_01TEST\n(no new output)");

    let done_empty = ToolArtifact::ExecOutput {
        exit_code: Some(0),
        output: ContentRef2::Inline { text: String::new() },
        exec_session_id: None,
        yielded: false,
        log_path: None,
        line_count: Some(0),
        output_bytes: Some(0),
    };
    let done_out = project_model(&done_empty, &budget, &fold);
    assert_eq!(done_out.text, "[exec] exit=0\n(no output)");
}

#[test]
fn exec_output_uses_tiered_exit_code_budgets_and_real_log_path() {
    let fold = FoldPolicy::default();
    let budget = OutputBudget::default();

    let ok_10k = format!("OK_HEAD\n{}OK_TAIL", "a".repeat(10_000));
    let ok_small = project_model(
        &ToolArtifact::ExecOutput {
            exit_code: Some(0),
            output: ContentRef2::Inline { text: ok_10k },
            exec_session_id: None,
            yielded: false,
            log_path: Some("/tmp/ok.log".to_string()),
            line_count: None,
            output_bytes: None,
        },
        &budget,
        &fold,
    );
    assert!(ok_small.text.contains("OK_HEAD") && ok_small.text.contains("OK_TAIL"));
    assert!(ok_small.continuation.is_none());

    let ok_16k = format!("OK_HEAD\n{}\nOK_TAIL", "b\n".repeat(8_000));
    let ok_large = project_model(
        &ToolArtifact::ExecOutput {
            exit_code: Some(0),
            output: ContentRef2::Inline { text: ok_16k },
            exec_session_id: None,
            yielded: false,
            log_path: Some("/tmp/ok.log".to_string()),
            line_count: None,
            output_bytes: None,
        },
        &budget,
        &fold,
    );
    assert!(!ok_large.text.contains("OK_HEAD"), "exit=0 overflow must keep tail only");
    assert!(ok_large.text.contains("OK_TAIL"));
    assert!(ok_large.text.contains("/tmp/ok.log"));
    let ok_body = ok_large.text.split_once('\n').map(|(_, b)| b).unwrap_or("");
    assert!(ok_body.chars().count() <= 12_000, "exit=0 body {} > 12000", ok_body.chars().count());

    let fail_16k = format!("ERR_ROOT_CAUSE\n{}\nSUMMARY_FAIL", "c\n".repeat(8_000));
    let fail_large = project_model(
        &ToolArtifact::ExecOutput {
            exit_code: Some(1),
            output: ContentRef2::Inline { text: fail_16k },
            exec_session_id: None,
            yielded: false,
            log_path: Some("/tmp/fail.log".to_string()),
            line_count: None,
            output_bytes: None,
        },
        &budget,
        &fold,
    );
    assert!(fail_large.text.contains("ERR_ROOT_CAUSE"), "exit!=0 must preserve head root cause");
    assert!(fail_large.text.contains("SUMMARY_FAIL"), "exit!=0 must preserve tail summary");
    assert!(fail_large.text.contains("/tmp/fail.log"));
    let fail_body = fail_large.text.split_once('\n').map(|(_, b)| b).unwrap_or("");
    assert!(fail_body.chars().count() <= 12_000, "exit!=0 body {} > 12000", fail_body.chars().count());
}

#[test]
fn file_read_truncates_on_line_boundary_with_inline_continuation_notice() {
    let fold = FoldPolicy::default();
    let budget = OutputBudget {
        model_chars: Some(260),
        ..OutputBudget::default()
    };
    let text: String = (1..=30)
        .map(|i| format!("L{i}: pub const ITEM_{i}: usize = {i};"))
        .collect::<Vec<_>>()
        .join("\n");
    let artifact = ToolArtifact::FileRead {
        path: "src/lib.rs".to_string(),
        content: ContentRef2::Inline { text },
        line_count: Some(30),
    };
    let out = project_model(&artifact, &budget, &fold);
    assert!(out.continuation.is_some());
    assert!(out.text.contains("[truncated at line "), "{}", out.text);
    assert!(out.text.contains("/30; call read(path=\"src/lib.rs\", start_line="), "{}", out.text);
    let body_before_notice = out
        .text
        .split_once("\n[truncated at line ")
        .map(|(head, _)| head)
        .expect("notice must sit on its own line");
    let last_line = body_before_notice.lines().last().unwrap();
    assert!(
        last_line.ends_with(';'),
        "must cut at whole line boundary instead of mid-token: {last_line}"
    );

    let renamed = super::artifact::project_model_for_tool("read_file", &artifact, &budget, &fold);
    assert!(
        renamed
            .text
            .contains("/30; call read_file(path=\"src/lib.rs\", start_line="),
        "{}",
        renamed.text
    );
}

#[test]
fn search_hits_surfaces_incomplete_and_filter_empty_metadata() {
    let fold = FoldPolicy::default();
    let budget = OutputBudget::default();

    let incomplete = ToolArtifact::SearchHits {
        query: "needle".to_string(),
        hits: vec![],
        total_matches: Some(0),
        meta: super::artifact::SearchOutcomeMeta {
            truncated: true,
            deadline_hit: true,
            cancelled_hit: false,
            files_scanned: Some(142),
            files_searched: Some(0),
            ..Default::default()
        },
    };
    let out = project_model(&incomplete, &budget, &fold);
    assert!(out.text.contains("truncated"), "{}", out.text);
    assert!(out.text.contains("deadline_hit"), "{}", out.text);
    assert!(out.text.contains("0/142 files matched filter"), "{}", out.text);

    let no_files = ToolArtifact::SearchHits {
        query: "needle".to_string(),
        hits: vec![],
        total_matches: Some(0),
        meta: super::artifact::SearchOutcomeMeta {
            truncated: false,
            deadline_hit: false,
            cancelled_hit: true,
            files_scanned: Some(0),
            files_searched: Some(0),
            ..Default::default()
        },
    };
    let out2 = project_model(&no_files, &budget, &fold);
    assert!(out2.text.contains("cancelled"), "{}", out2.text);
    assert!(out2.text.contains("0 files scanned"), "{}", out2.text);
}

#[test]
fn exec_output_preserves_spill_notice_dedups_truncation_header_and_snaps_lines() {
    let fold = FoldPolicy::default();
    let budget = OutputBudget {
        model_chars: Some(6_000),
        ..OutputBudget::default()
    };

    let notice = format!(
        "[exec 模型面泄洪 · ADR-0035]\nexecs_01TEST 累计 90000 B > 16384 B\n  路径: /tmp/very-long-spill.log\n----- 8< -----\n{}\n----->8 -----\n",
        "tail line content\n".repeat(140)
    );
    assert!(notice.chars().count() > 2_000);
    let spill_out = project_model(
        &ToolArtifact::ExecOutput {
            exit_code: None,
            output: ContentRef2::Inline { text: notice.clone() },
            exec_session_id: Some("execs_01TEST".to_string()),
            yielded: true,
            log_path: Some("/tmp/very-long-spill.log".to_string()),
            line_count: None,
            output_bytes: None,
        },
        &budget,
        &fold,
    );
    assert!(spill_out.text.contains("[exec 模型面泄洪 · ADR-0035]"), "{}", spill_out.text);
    assert!(spill_out.text.contains("/tmp/very-long-spill.log"), "{}", spill_out.text);
    assert_eq!(spill_out.text.matches("[truncated:").count(), 0, "{}", spill_out.text);

    let repeated_lines: String = (0..180)
        .map(|i| format!("LINE_{i:04}: payload_segment_abcdefghijklmnopqrstuvwxyz\n"))
        .collect();
    let double_trunc_input = format!("[truncated: 5000 bytes omitted earlier]\n{repeated_lines}");
    let dedup_out = project_model(
        &ToolArtifact::ExecOutput {
            exit_code: Some(0),
            output: ContentRef2::Inline {
                text: double_trunc_input,
            },
            exec_session_id: None,
            yielded: false,
            log_path: Some("/tmp/dedup.log".to_string()),
            line_count: None,
            output_bytes: None,
        },
        &budget,
        &fold,
    );
    assert_eq!(
        dedup_out.text.matches("[truncated:").count(),
        1,
        "must not emit double truncation headers:\n{}",
        dedup_out.text
    );
    assert!(
        dedup_out.text.contains("5000 bytes earlier"),
        "{}",
        dedup_out.text
    );
    let first_tail_line = dedup_out
        .text
        .lines()
        .nth(2)
        .expect("tail content line must exist");
    assert!(
        first_tail_line.starts_with("LINE_"),
        "tail must snap to line boundary: {first_tail_line}"
    );

    let fail_lines: String = (0..220)
        .map(|i| format!("FAIL_{i:04}: detail_payload_0123456789abcdef\n"))
        .collect();
    let fail_out = project_model(
        &ToolArtifact::ExecOutput {
            exit_code: Some(101),
            output: ContentRef2::Inline { text: fail_lines },
            exec_session_id: None,
            yielded: false,
            log_path: Some("/tmp/fail-snap.log".to_string()),
            line_count: None,
            output_bytes: None,
        },
        &budget,
        &fold,
    );
    let (head_part, rest) = fail_out
        .text
        .split_once("\n\n[truncated: ")
        .expect("head+tail marker must exist");
    let (_, tail_part) = rest
        .split_once("]\n\n")
        .expect("tail section must follow marker");
    let last_head_line = head_part.lines().last().expect("head line must exist");
    let first_fail_tail_line = tail_part.lines().next().expect("tail line must exist");
    assert!(
        last_head_line.ends_with("0123456789abcdef"),
        "head must snap to line boundary: {last_head_line}"
    );
    assert!(
        first_fail_tail_line.starts_with("FAIL_"),
        "fail tail must snap to line boundary: {first_fail_tail_line}"
    );
}

#[test]
fn file_mutation_omits_full_unified_diff_from_model_text_while_keeping_v3_diff() {
    let added_lines: String = (1..=200)
        .map(|i| format!("+fn generated_helper_{i}() -> usize {{ {i} }}\n"))
        .collect();
    let unified = format!(
        "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -10,3 +10,203 @@\n fn anchor() {{}}\n{added_lines}"
    );
    let artifact = ToolArtifact::FileMutation {
        path: "src/lib.rs".to_string(),
        op: super::artifact::FileOp::Updated,
        lines_added: 200,
        lines_removed: 0,
        diff: ContentRef2::Inline {
            text: unified.clone(),
        },
    };

    let model = project_model(&artifact, &OutputBudget::default(), &FoldPolicy::default());
    assert!(model.text.contains("[src/lib.rs] Updated +200/-0"), "{}", model.text);
    assert!(model.text.contains("@@ -10,3 +10,203 @@"), "{}", model.text);
    assert!(
        !model.text.contains("generated_helper_1"),
        "completed edit must not echo full unified diff body back into model context"
    );
    assert!(model.text.len() < 200, "model text too large: {}", model.text.len());

    let v3 = project_v3_view(&artifact);
    let super::artifact_view::V3ToolView::FileMutation {
        diff: ContentRef2::Inline { text: v3_diff },
        ..
    } = v3
    else {
        panic!("expected V3ToolView::FileMutation");
    };
    assert_eq!(v3_diff, unified, "UI V3 diff must stay intact");
}
