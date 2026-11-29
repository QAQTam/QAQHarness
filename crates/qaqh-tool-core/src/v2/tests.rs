//! P4-1 红→绿反证不变量（ADR-0049 落地清单 5 组）：
//!
//! 1. 大载荷自动落 Blob：模型侧截断附精确续读指引，前端/审计持完整引用；
//! 2. `ToolFailure` 模型面脱敏：`internal_cause_chain` 物理不外泄；
//! 3. `ResourceScope::Opaque` 强制判定独占；
//! 4. Custom 白名单含未知旧名严格 Fail-Closed 产出诊断（绝不回退全放行）;
//! 5. 全部投影 0 `serde_json::Value`（postcard 往返即证明）。

use std::sync::Arc;
use std::time::Duration;

use sha2::Digest;

use super::artifact::{
    extern_text_if_large, project_audit, project_model, project_v3_view, ContentRef2,
    FoldPolicy, InMemoryBlobStore, ToolArtifact,
};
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

/// 测试桩上下文（字段面与生产一致；执行面不触达）。
pub(crate) fn stub_context() -> ToolCallContext {
    ToolCallContext {
        call_id: "call-v2-test".to_string(),
        session_id: "session-v2-test".to_string(),
        workspace_root: std::path::PathBuf::from("/tmp/qaqh-tool-core-v2"),
        permission_level: qaqh_types::policy::PermissionLevel::WorkspaceWrite,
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

/// ── 不变量 1：大载荷自动落 Blob ─────────────────────────────────────────
#[test]
fn big_payload_blobs_and_model_projection_carries_continuation_hint() {
    let store = InMemoryBlobStore::default();
    let big = "x".repeat(20 * 1024);
    let content = extern_text_if_large(big.clone(), &store).expect("blob put");
    let ContentRef2::Blob { hash, len } = &content else {
        panic!("20 KiB payload must be externalized");
    };
    assert_eq!(*len, 20 * 1024);
    // 内容寻址：哈希即原文 sha256。
    assert_eq!(*hash, qaqh_core_vocab::ContentHash::from_bytes(
        sha2::Sha256::digest(big.as_bytes()).into()
    ));

    let artifact = ToolArtifact::FileRead {
        path: "big.txt".to_string(),
        content: content.clone(),
        line_count: Some(1),
    };
    // 模型面：截断 + 精确续读指引（取 Blob）。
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
    // 前端面：持完整 ContentRef（V3 BlobTransfer 按需拉取）。
    let v3 = project_v3_view(&artifact);
    let super::artifact::V3ToolView::FileRead { content: v3_content, .. } = &v3 else {
        panic!("v3 view kind must mirror the artifact");
    };
    assert_eq!(v3_content, &content);
    // 审计面：持 content_hash + len 零拷贝存证。
    let audit = project_audit(&artifact);
    assert_eq!(audit.blobs.len(), 1);
    assert_eq!(audit.total_bytes, 20 * 1024);
    // 小文本仍内联。
    let small = extern_text_if_large("tiny".to_string(), &store).expect("inline");
    assert!(matches!(small, ContentRef2::Inline { .. }));
}

/// ── 不变量 2：模型面脱敏（internal_cause_chain 物理不外泄）──────────────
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
    // 审计面保留完整链供事后排障。
    let audit_text = failure.audit_text();
    assert!(audit_text.contains("sk-secret-token-value"));
    assert!(audit_text.contains("os error 13"));
}

/// ── 不变量 3：Opaque 强制判定独占 ────────────────────────────────────────
#[test]
fn opaque_scope_forces_exclusive_scheduling() {
    let scope = ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
        workdir: "/tmp".to_string(),
    });
    assert!(scope.requires_exclusive());
    // Declared 写路径不独占（由 capabilities 并发档位决定）。
    let declared = ResourceScope::Declared(vec![super::scope::ResourceAccess::WritePath {
        path: "a.txt".to_string(),
    }]);
    assert!(!declared.requires_exclusive());
    assert!(ResourceScope::None.declared().is_empty());
}

/// ── 不变量 4：Custom 白名单 Fail-Closed ──────────────────────────────────
/// （核心反证在 `registry.rs`；此处补端到端：未授权旧名调用被面拒绝。）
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
    // 幽灵路由：诊断携带工具名，提示词路由条目为空。
    assert!(surface.prompt_routing_entries().is_empty());
}

/// ── 不变量 5：全部投影 0 serde_json::Value（postcard 往返）───────────────
#[test]
fn projections_roundtrip_through_postcard_without_json_values() {
    let store = InMemoryBlobStore::default();
    let artifact = ToolArtifact::External {
        server: "ext".to_string(),
        tool: "query".to_string(),
        payload: extern_text_if_large("{\"k\": 1}".to_string(), &store).expect("payload"),
        preview: "{\"k\": 1}".to_string(),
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
    // postcard 往返保真（位置编码，无字段名逃生口）。
    let decoded: super::artifact::V3ToolView =
        postcard::from_bytes(&postcard::to_stdvec(&v3).unwrap()).expect("roundtrip");
    assert_eq!(decoded, v3);
}

/// 擦除工具端到端：解码 → 资源 → 执行（内存自闭环）。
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
                routing_hint: Some("echo: repeat input".to_string()),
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
    // spec 单源自声明可读。
    assert_eq!(tool.spec().name.as_str(), "echo");
    assert_eq!(tool.spec().domain_name(), "control_plane");
}

#[test]
fn project_model_preserves_actionable_facts_across_domains_and_respects_budget() {
    let budget = OutputBudget::default();
    let fold = FoldPolicy::default();

    let hits = ToolArtifact::SearchHits {
        query: "fn foo".to_string(),
        hits: vec![super::artifact::SearchHit {
            path: "src/lib.rs".to_string(),
            line: Some(42),
            excerpt: "pub fn foo() {}".to_string(),
        }],
        total_matches: Some(1),
    };
    let hits_out = project_model(&hits, &budget, &fold);
    assert!(hits_out.text.contains("src/lib.rs:42: pub fn foo() {}"), "{}", hits_out.text);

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
                id: "t1".into(),
                status: super::artifact::TodoStatus::InProgress,
                title: "fix project_model".to_string(),
                description: "keep full items".to_string(),
                evidence: None,
                owner: None,
            },
            super::artifact::TodoItemView {
                id: "t2".into(),
                status: super::artifact::TodoStatus::Completed,
                title: "freeze contracts".to_string(),
                description: String::new(),
                evidence: None,
                owner: None,
            },
        ],
    };
    let todos_out = project_model(&todos, &budget, &fold);
    assert!(todos_out.text.contains("- [~] fix project_model | keep full items"));
    assert!(todos_out.text.contains("- [x] freeze contracts"));

    // OutputBudget 真正参与裁剪，超出返回 continuation。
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

// ── P5-0：`V3ToolFailure` 脱敏投影反证（v4.10 spec §4）──

/// 带 `SECRET_TOKEN` 内部原因链的样例失败。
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

/// `V3ToolFailure` 物理无 `internal_cause_chain` 字段：序列化面不含该字段名，
/// 内部原因链文本不得外泄，五个脱敏字段必须齐全。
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

/// `project_v3_failure` 精确保留 `code` / `retryable` / `recovery_hint`，
/// `stage` 归一为稳定 snake_case，summary 保留脱敏明细但剔除内部链。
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

// ── D1-1 §4：qaqh-core-vocab JSON 面 enum snake_case golden 反证 ─────────
// 迁出自 qaqh-core-vocab（v3-ci.yml 静态红线严禁该目录出现任何 serde_json 字面量）。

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
    use qaqh_core_vocab::*;
    use serde_json::to_string;

    // domain.rs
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
    assert_snake_case(&to_string(&InputPurpose::TriggerTurn).unwrap(), "trigger_turn", "TriggerTurn");
    assert_snake_case(&to_string(&InputPurpose::QueueOnly).unwrap(), "queue_only", "QueueOnly");
    assert_snake_case(&to_string(&TitleSource::Auto).unwrap(), "auto", "Auto");
    assert_snake_case(&to_string(&TodoStatus::InProgress).unwrap(), "in_progress", "InProgress");
    // exec.rs
    assert_snake_case(&to_string(&ExecSessionState::TimedOut).unwrap(), "timed_out", "TimedOut");
    assert_snake_case(&to_string(&ExecStopReason::TurnCancelled).unwrap(), "turn_cancelled", "TurnCancelled");
    // tool_catalog.rs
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
    // tool_mode.rs
    assert_snake_case(&to_string(&ToolMode::Standard).unwrap(), "standard", "Standard");
    // agent.rs
    assert_snake_case(&to_string(&InterAgentActor::User).unwrap(), "user", "User");
    assert_snake_case(
        &to_string(&SubagentTerminalKind::Completed).unwrap(),
        "completed",
        "Completed",
    );
}
