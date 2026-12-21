
use std::sync::{Arc, Mutex, Weak};

use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};
use qaqh_tool_core::tool_api::ToolErrorCode;
use qaqh_tool_core::v2::artifact::{ContentRef2, TodoItemView, ToolArtifact};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ErasedAsyncTool, OpaqueBoundary, ResourceAccess, ResourceScope,
    ToolDomain, ToolSpec,
};
use qaqh_tool_core::{ToolCallContext, ToolError, ToolErrorKind, ToolExecutionError, ToolRisk};

use crate::workspace::ask_user::AskTool;
use crate::workspace::manager::{
    TOOL_CALL_NAME, TOOL_SEARCH_NAME, ToolCallArgs, ToolManager, ToolSearchArgs,
};
use crate::workspace::skill::SkillListTool;
use crate::workspace::todo::typed::{TodoUpdateTool, TodoWriteTool};
use crate::workspace::a2ui::tool::A2uiTool;
use crate::workspace::web::{SearchTool, WebFetchTool};

const READ_ONLY: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Parallel,
    streaming: false,
    cancel_grace: std::time::Duration::from_secs(1),
    idempotent: true,
    workspace_bound: true,
    interactive: false,
    image_output: false,
};

const READ_ONLY_UNBOUND: ToolCapabilities = ToolCapabilities {
    workspace_bound: false,
    ..READ_ONLY
};

const SESSION_MUTATING: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Serial,
    cancel_grace: std::time::Duration::from_secs(1),
    idempotent: false,
    workspace_bound: false,
    interactive: false,
    image_output: false,
    streaming: false,
};

const INTERACTIVE: ToolCapabilities = ToolCapabilities {
    interactive: true,
    ..SESSION_MUTATING
};

fn spec_of(
    name: &'static str,
    domain: ToolDomain,
    description: &'static str,
    category: ToolCategory,
    risk: ToolRisk,
    capabilities: ToolCapabilities,
    default_timeout: std::time::Duration,
) -> ToolSpec {
    ToolSpec {
        name: ToolName::new(name).expect("static tool name must be valid"),
        domain,
        description: description.to_owned(),
        category,
        risk,
        capabilities,
        output_budget: OutputBudget::default(),
        default_timeout,
    }
}

fn bridge(error: ToolExecutionError) -> qaqh_tool_core::v2::ToolFailure {
    error.to_v2_failure()
}

fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let host = authority.split(':').next()?;
    (!host.is_empty()).then(|| host.to_string())
}

impl AsyncTool for WebFetchTool {
    type Args = crate::workspace::web::WebFetchArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "web_fetch",
            ToolDomain::Web,
            "Fetch a URL over HTTP.",
            ToolCategory::Net,
            ToolRisk::ReadOnly,
            READ_ONLY_UNBOUND,
            std::time::Duration::from_secs(30),
        )
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["web", "http", "url", "fetch", "browser", "download", "page"]
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        let mut resources = Vec::new();
        if let Some(host) = url_host(&args.url) {
            resources.push(ResourceAccess::NetworkHost { host });
        }
        if let Some(output) = args.output.as_deref().filter(|path| !path.is_empty()) {
            resources.push(ResourceAccess::WritePath {
                path: output.to_owned(),
            });
        }
        if resources.is_empty() {
            ResourceScope::None
        } else {
            ResourceScope::Declared(resources)
        }
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        Box::pin(async move {
            let url = args.url.clone();
            if !url.starts_with("http") {
                let mut error = ToolError::new(
                    ToolErrorKind::InvalidArguments,
                    "web_fetch: 'url' (starting with http) is required; web search is handled by the model's built-in web_search tool",
                );
                error.code = ToolErrorCode::parse_or_builtin(
                    "missing_url",
                    ToolErrorKind::InvalidArguments,
                );
                error.hint =
                    Some("Pass a URL to fetch, or rely on the model's server-side web_search.".into());
                return Err(ToolExecutionError::Recoverable(error).to_v2_failure());
            }
            let content = match ctx.official_web.clone() {
                Some(backend) => {
                    let ctx_bg = Arc::clone(&ctx);
                    let url_bg = url.clone();
                    let output_bg = args.output.clone();
                    tokio::task::spawn_blocking(move || {
                        crate::workspace::web::fetch_official(
                            &ctx_bg,
                            &backend,
                            &url_bg,
                            output_bg.as_deref(),
                        )
                    })
                    .await
                    .map_err(|join_err| {
                        qaqh_tool_core::v2::ToolFailure::new(
                            qaqh_tool_core::v2::ErrorStage::Execution,
                            qaqh_tool_core::v2::ToolErrorCode::io_fault(),
                            qaqh_tool_core::v2::ErrorDetail::IoFault {
                                reason: format!("official web fetch worker failed: {join_err}"),
                            },
                        )
                    })?
                    .map_err(bridge)?
                }
                None => {
                    let client = crate::workspace::web::http_agent(ctx.timeout.as_secs().max(1));
                    let readable = crate::workspace::web::fetch_readable(client, url.clone())
                        .await
                        .map_err(bridge)?;
                    if let Some(output) = args.output.clone() {
                        let ctx_bg = Arc::clone(&ctx);
                        tokio::task::spawn_blocking(move || {
                            crate::workspace::web::persist_output(&ctx_bg, Some(&output), readable)
                        })
                        .await
                        .map_err(|join_err| {
                            qaqh_tool_core::v2::ToolFailure::new(
                                qaqh_tool_core::v2::ErrorStage::Execution,
                                qaqh_tool_core::v2::ToolErrorCode::io_fault(),
                                qaqh_tool_core::v2::ErrorDetail::IoFault {
                                    reason: format!("persist output worker failed: {join_err}"),
                                },
                            )
                        })?
                    } else {
                        readable
                    }
                }
            };
            Ok(ToolArtifact::WebDocument {
                url,
                content: ContentRef2::Inline { text: content },
            })
        })
    }
}

impl AsyncTool for SearchTool {
    type Args = crate::workspace::web::WebSearchArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "search",
            ToolDomain::Web,
            "Search the web via official Search API.",
            ToolCategory::Net,
            ToolRisk::ReadOnly,
            READ_ONLY_UNBOUND,
            std::time::Duration::from_secs(30),
        )
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["web", "internet", "online", "query", "lookup"]
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::Globe,
            "搜索网页",
            "已搜索网页",
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            let query = args.query.clone();
            SearchTool
                .execute(&ctx, args)
                .map(|output| ToolArtifact::WebDocument {

                    url: query,
                    content: ContentRef2::Inline {
                        text: output.text.clone(),
                    },
                })
                .map_err(bridge)
        })
    }
}

impl AsyncTool for AskTool {
    type Args = crate::workspace::ask_user::AskArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "ask",
            ToolDomain::Interaction,
            "Ask the user clarification questions in ASK v1 format (see qaqh-ask skill).",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            INTERACTIVE,
            std::time::Duration::ZERO,
        )
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["question", "clarify", "prompt", "user", "choice", "input"]
    }

    fn auto_approve(&self) -> bool {
        true
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            AskTool
                .execute(&ctx, args)
                .map(|output| ToolArtifact::AskCard {
                    question_count: output.questions.len() as u32,
                    document_preview: output.summary_text(),
                })
                .map_err(bridge)
        })
    }
}

fn todo_items_view(items: &[crate::workspace::todo::typed::TodoItemView]) -> Vec<TodoItemView> {
    items.iter().cloned().collect()
}

impl AsyncTool for TodoWriteTool {
    type Args = crate::workspace::todo::typed::TodoWriteArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "todo_write",
            ToolDomain::Todo,
            "Replace full todo plan (full-replace): `- [ ]|~|x|- title`. Assigns IDs 01-99.",
            ToolCategory::Write,
            ToolRisk::Write,
            SESSION_MUTATING,
            std::time::Duration::from_secs(15),
        )
    }

    fn mode_membership(&self) -> qaqh_tool_core::v2::ToolModeMembership {
        qaqh_tool_core::v2::ToolModeMembership {
            standard_direct: true,
            ..qaqh_tool_core::v2::ToolModeMembership::NONE
        }
    }

    fn auto_approve(&self) -> bool {
        true
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = TodoWriteTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args)
                .map(|output| ToolArtifact::TodoSnapshot {
                    items: todo_items_view(&output.items),
                })
                .map_err(bridge)
        })
    }
}

impl AsyncTool for TodoUpdateTool {
    type Args = crate::workspace::todo::typed::TodoUpdateArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "todo_update",
            ToolDomain::Todo,
            "Update one todo item status by numeric id (1-99).",
            ToolCategory::Write,
            ToolRisk::Write,
            SESSION_MUTATING,
            std::time::Duration::from_secs(15),
        )
    }

    fn mode_membership(&self) -> qaqh_tool_core::v2::ToolModeMembership {
        qaqh_tool_core::v2::ToolModeMembership {
            standard_direct: true,
            ..qaqh_tool_core::v2::ToolModeMembership::NONE
        }
    }

    fn auto_approve(&self) -> bool {
        true
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::ListChecks,
            "更新待办状态",
            "已更新待办",
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = TodoUpdateTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args)
                .map(|output| ToolArtifact::TodoSnapshot {
                    items: todo_items_view(&output.items),
                })
                .map_err(bridge)
        })
    }
}

impl AsyncTool for SkillListTool {
    type Args = crate::workspace::skill::SkillListArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "skill_list",
            ToolDomain::Skill,
            "List skills or load one skill's instructions/files by `name`.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            READ_ONLY,
            std::time::Duration::from_secs(15),
        )
    }

    fn mode_membership(&self) -> qaqh_tool_core::v2::ToolModeMembership {
        qaqh_tool_core::v2::ToolModeMembership {
            standard_direct: true,
            ..qaqh_tool_core::v2::ToolModeMembership::NONE
        }
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            SkillListTool
                .execute(&ctx, args)
                .map(|output| {
                    let mut entries = Vec::new();
                    if let Some(skills) = &output.skills {
                        entries.push(format!("[skills] {} skill(s)", skills.len()));
                        for skill in skills {
                            entries.push(format!(
                                "- {} ({}/{}): {}",
                                skill.name, skill.origin, skill.scope, skill.description
                            ));
                        }
                    }
                    if let Some(diagnostics) = &output.diagnostics {
                        for diag in diagnostics {
                            entries.push(format!(
                                "! [{}] {}: {}",
                                diag.severity,
                                diag.source.display(),
                                diag.message
                            ));
                        }
                    }
                    if let Some(resources) = &output.resources {
                        let skill_name = output.skill.as_deref().unwrap_or("skill");
                        entries.push(format!(
                            "[skill {skill_name}] {} resource(s)",
                            resources.len()
                        ));
                        for resource in resources {
                            if let Some(abs) = &resource.absolute_path {
                                entries.push(format!("- {}: {}", resource.relative_path, abs));
                            } else if let Some(content) = &resource.content {
                                entries.push(format!(
                                    "### {}\n{}",
                                    resource.relative_path, content
                                ));
                            } else {
                                entries.push(format!("- {}", resource.relative_path));
                            }
                        }
                    }
                    ToolArtifact::SkillListing {
                        names: output
                            .skills
                            .as_ref()
                            .map(|skills| skills.iter().map(|s| s.name.clone()).collect())
                            .unwrap_or_default(),
                        resources: output
                            .resources
                            .as_ref()
                            .map(|resources| {
                                resources
                                    .iter()
                                    .map(|resource| {
                                        resource
                                            .absolute_path
                                            .clone()
                                            .unwrap_or_else(|| resource.relative_path.clone())
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                        entries,
                    }
                })
                .map_err(bridge)
        })
    }
}

pub struct ToolSearchToolV2 {
    pub manager: Weak<Mutex<ToolManager>>,
}

impl AsyncTool for ToolSearchToolV2 {
    type Args = ToolSearchArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            TOOL_SEARCH_NAME,
            ToolDomain::ControlPlane,
            "Search deferred tools and parameter schemas by keyword or `*`; run hits via `tool_call`.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            READ_ONLY,
            std::time::Duration::from_secs(15),
        )
    }

    fn mode_membership(&self) -> qaqh_tool_core::v2::ToolModeMembership {
        qaqh_tool_core::v2::ToolModeMembership {
            standard_direct: true,
            ..qaqh_tool_core::v2::ToolModeMembership::NONE
        }
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let manager = Weak::clone(&self.manager);
        let _ = ctx;
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            let query = args.query.clone();
            let max_results = args.max_results.max(1) as usize;
            match manager.upgrade() {
                None => Err(qaqh_tool_core::v2::ToolFailure::new(
                    qaqh_tool_core::v2::ErrorStage::Execution,
                    qaqh_tool_core::v2::ToolErrorCode::io_fault(),
                    qaqh_tool_core::v2::ErrorDetail::PolicyDenied {
                        reason: "tool registry unavailable".to_string(),
                    },
                )),
                Some(manager_arc) => {
                    let manager = manager_arc
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let hits = manager.search_tools(&query, max_results);
                    let response = serde_json::json!({
                        "status": "ok",
                        "query": query,
                        "hits": hits,
                        "usage": "Invoke any listed tool via tool_call(name, arguments).",
                    });
                    Ok(ToolArtifact::ControlAck {
                        tool: TOOL_SEARCH_NAME.to_string(),
                        message: response.to_string(),
                    })
                }
            }
        })
    }
}

pub struct ToolCallToolV2;

impl AsyncTool for ToolCallToolV2 {
    type Args = ToolCallArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            TOOL_CALL_NAME,
            ToolDomain::ControlPlane,
            "Invoke a deferred tool discovered via `tool_search`.",
            ToolCategory::Exec,
            ToolRisk::Write,
            SESSION_MUTATING,
            std::time::Duration::from_secs(120),
        )
    }

    fn mode_membership(&self) -> qaqh_tool_core::v2::ToolModeMembership {
        qaqh_tool_core::v2::ToolModeMembership {
            standard_direct: true,
            ..qaqh_tool_core::v2::ToolModeMembership::NONE
        }
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::Opaque(OpaqueBoundary::ProgrammaticSubcalls)
    }

    fn run(&self, _ctx: Arc<ToolCallContext>, _args: Self::Args) -> BoxToolFuture {
        Box::pin(std::future::ready(Err(
            qaqh_tool_core::v2::ToolFailure::new(
                qaqh_tool_core::v2::ErrorStage::Execution,
                qaqh_tool_core::v2::ToolErrorCode::io_fault(),
                qaqh_tool_core::v2::ErrorDetail::PolicyDenied {
                    reason: "tool_call must be dispatched via session runtime".to_string(),
                },
            ),
        )))
    }
}

pub fn v2_tools(
    todo_host: Arc<dyn crate::workspace::todo::TodoHost>,
    manager: Weak<Mutex<ToolManager>>,
) -> Vec<ErasedAsyncTool> {
    let mut tools = vec![
        ErasedAsyncTool::erase(WebFetchTool),
        ErasedAsyncTool::erase(SearchTool),
        ErasedAsyncTool::erase(AskTool),
        ErasedAsyncTool::erase(TodoWriteTool {
            host: todo_host.clone(),
        }),
        ErasedAsyncTool::erase(TodoUpdateTool { host: todo_host }),
    ];
    #[cfg(feature = "local-fs")]
    {
        tools.push(ErasedAsyncTool::erase(SkillListTool));
        tools.push(ErasedAsyncTool::erase(A2uiTool));
        tools.push(ErasedAsyncTool::erase(ToolSearchToolV2 { manager }));
        tools.push(ErasedAsyncTool::erase(ToolCallToolV2));
    }
    #[cfg(not(feature = "local-fs"))]
    {
        let _ = manager;
    }
    tools
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use qaqh_tool_core::tool_api::{CancellationToken, SandboxMode, SandboxSpec};
    use qaqh_tool_core::v2::{ErrorDetail, ErrorStage};

    fn ctx() -> Arc<ToolCallContext> {
        Arc::new(ToolCallContext {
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
            source: qaqh_tool_core::tool_api::ToolCallSource::Model,
        })
    }

    #[test]
    fn all_specs_declared_and_capabilities_match_table() {
        let manager = crate::workspace::registration::build_tool_manager(Arc::new(
            crate::workspace::todo::MemoryTodoHost::default(),
        ));
        let tools = v2_tools(
            Arc::new(crate::workspace::todo::MemoryTodoHost::default()),
            Arc::downgrade(&manager),
        );
        assert_eq!(tools.len(), 9);
        for tool in &tools {
            let name = tool.spec().name.as_str().to_owned();
            assert!(
                tool.spec().description.chars().count() <= 280,
                "{name} description over 280-char guard"
            );
        }
        let names: Vec<&str> = tools.iter().map(|t| t.spec().name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "web_fetch",
                "search",
                "ask",
                "todo_write",
                "todo_update",
                "skill_list",
                "a2ui",
                "tool_search",
                "tool_call",
            ]
        );
    }

    #[tokio::test]
    async fn web_fetch_declares_network_host_and_fails_closed_on_bad_args() {
        let tool = ErasedAsyncTool::erase(WebFetchTool);
        let declared = tool.resources(&serde_json::json!({ "url": "https://example.com/a" }));
        let ResourceScope::Declared(resources) = declared else {
            panic!("web_fetch must declare its network host");
        };
        assert_eq!(resources[0].key(), "example.com");

        let failure = tool
            .run(ctx(), &serde_json::json!({}))
            .expect("decode ok")
            .await
            .expect_err("missing url must fail");
        assert_eq!(failure.stage, ErrorStage::ArgsDecode);
        assert_eq!(failure.code.as_str(), "field_violation");
        assert!(matches!(failure.detail, ErrorDetail::FieldViolation { .. }));
    }

    #[tokio::test]
    async fn strict_args_decode_fails_closed() {
        let tool = ErasedAsyncTool::erase(SkillListTool);
        let failure = match tool.run(ctx(), &serde_json::json!({ "ghost": 1 })) {
            Err(failure) => failure,
            Ok(_) => panic!("unknown field must fail decode"),
        };
        assert_eq!(failure.stage, ErrorStage::ArgsDecode);
        assert!(matches!(failure.detail, ErrorDetail::FieldViolation { .. }));
    }

    #[tokio::test]
    async fn todo_write_roundtrips_to_snapshot() {
        let tool = ErasedAsyncTool::erase(TodoWriteTool {
            host: Arc::new(crate::workspace::todo::MemoryTodoHost::default()),
        });
        let artifact = tool
            .run(
                ctx(),
                &serde_json::json!({ "list": "- [ ] alpha\n- [~] beta | desc" }),
            )
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::TodoSnapshot { items } = artifact else {
            panic!("todo_write must produce TodoSnapshot");
        };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].status, qaqh_protocol::TodoStatus::Pending);
        assert_eq!(items[1].status, qaqh_protocol::TodoStatus::InProgress);
        assert_eq!(items[0].title, "alpha");
    }

    #[tokio::test]
    async fn tool_search_returns_schema_without_promoting_surface() {
        let manager = crate::workspace::registration::build_tool_manager(Arc::new(
            crate::workspace::todo::MemoryTodoHost::default(),
        ));
        manager.lock().unwrap().apply_standard_direct();
        let tool = ErasedAsyncTool::erase(ToolSearchToolV2 {
            manager: Arc::downgrade(&manager),
        });
        let artifact = tool
            .run(ctx(), &serde_json::json!({ "query": "image" }))
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::ControlAck { tool: name, message } = artifact else {
            panic!("tool_search must produce ControlAck");
        };
        assert_eq!(name, "tool_search");
        assert!(message.contains("read_image"));
        assert!(message.contains("parameters"));
        assert!(message.contains("tool_call"));
        assert!(
            !manager
                .lock()
                .unwrap()
                .filtered_defs()
                .iter()
                .any(|d| d.function.name == "read_image"),
            "Route B keeps deferred tools out of direct defs"
        );
    }

    #[test]
    fn url_host_extracts_authority() {
        assert_eq!(
            url_host("https://example.com:8443/a?b#c").as_deref(),
            Some("example.com")
        );
        assert_eq!(url_host("not-a-url"), None);
        assert_eq!(url_host("ftp://user@host.example/x").as_deref(), Some("host.example"));
    }
}
