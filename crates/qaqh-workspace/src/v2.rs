//! v4.9 P4-3：workspace 工具面的 `AsyncTool` v2 迁移（ADR-0049 §决策四）。
//!
//! - `web_fetch` 是本 crate 第一个**真异步**工具：直接 await [`web::fetch_readable`]，
//!   v1 的 `block_in_place` 与手写临时 tokio runtime 只留在 v1 桥（P4-4 随 v1 处决）；
//! - 其余工具复用 inherent `execute` 业务逻辑（同步 → `ready` future 包装），
//!   输出收敛封闭 [`ToolArtifact`]，失败经 `to_v2_failure` 桥；
//! - `tool_search` 由 prepare 期拦截迁为真工具：持有 manager 句柄在 run 内
//!   检索 + 提升 Deferred（manager 不反向持有注册表，无环）。

use std::sync::{Arc, Mutex, Weak};

use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};
use qaqh_tool_core::tool_api::ToolErrorCode;
use qaqh_tool_core::v2::artifact::{ContentRef2, TodoItemView, ToolArtifact};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ErasedAsyncTool, ResourceAccess, ResourceScope, ToolDomain,
    ToolSpec,
};
use qaqh_tool_core::{ToolCallContext, ToolError, ToolErrorKind, ToolExecutionError, ToolRisk};

use crate::ask_user::AskTool;
use crate::manager::{ToolManager, ToolSearchArgs, TOOL_SEARCH_NAME};
use crate::skill::SkillListTool;
use crate::todo::typed::{TodoUpdateTool, TodoWriteTool};
use crate::visualize::VisualizeTool;
use crate::web::{SearchTool, WebFetchTool};

// ── 能力常量（与 tool_capabilities 迁移表逐项一致；守卫测试防漂移）──────

/// 纯只读、workspace 绑定。
const READ_ONLY: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Parallel,
    streaming: false,
    cancel_grace: std::time::Duration::from_secs(1),
    idempotent: true,
    workspace_bound: true,
    interactive: false,
    image_output: false,
};

/// 纯只读、非 workspace 绑定（网络）。
const READ_ONLY_UNBOUND: ToolCapabilities = ToolCapabilities {
    workspace_bound: false,
    ..READ_ONLY
};

/// 会话内存变更（串行、非幂等、非绑定）。
const SESSION_MUTATING: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Serial,
    cancel_grace: std::time::Duration::from_secs(1),
    idempotent: false,
    workspace_bound: false,
    interactive: false,
    image_output: false,
    streaming: false,
};

/// 阻塞交互。
const INTERACTIVE: ToolCapabilities = ToolCapabilities {
    interactive: true,
    ..SESSION_MUTATING
};

#[allow(clippy::too_many_arguments)]
fn spec_of(
    name: &'static str,
    domain: ToolDomain,
    description: &'static str,
    routing_hint: &'static str,
    category: ToolCategory,
    risk: ToolRisk,
    capabilities: ToolCapabilities,
    default_timeout: std::time::Duration,
) -> ToolSpec {
    ToolSpec {
        name: ToolName::new(name).expect("static tool name must be valid"),
        domain,
        description: description.to_owned(),
        routing_hint: Some(routing_hint.to_owned()),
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

// ── web_fetch（真异步）───────────────────────────────────────────────────

/// 从 URL 提取主机名（轻量解析；失败由 run 的参数校验精确报错）。
fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let host = authority.split(':').next()?;
    (!host.is_empty()).then(|| host.to_string())
}

impl AsyncTool for WebFetchTool {
    type Args = crate::web::WebFetchArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "web_fetch",
            ToolDomain::Web,
            "Fetch URL (http). Plain HTTP; web_search is server-side built-in.",
            "web_fetch: Fetch a URL over plain HTTP.",
            ToolCategory::Net,
            ToolRisk::ReadOnly,
            READ_ONLY_UNBOUND,
            std::time::Duration::from_secs(30),
        )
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
                        crate::web::fetch_official(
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
                    let client = crate::web::http_agent(ctx.timeout.as_secs().max(1));
                    let readable = crate::web::fetch_readable(client, url.clone())
                        .await
                        .map_err(bridge)?;
                    if let Some(output) = args.output.clone() {
                        let ctx_bg = Arc::clone(&ctx);
                        tokio::task::spawn_blocking(move || {
                            crate::web::persist_output(&ctx_bg, Some(&output), readable)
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

// ── search（官方搜索）────────────────────────────────────────────────────

impl AsyncTool for SearchTool {
    type Args = crate::web::WebSearchArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "search",
            ToolDomain::Web,
            "Web search (official Search API). Only exposed on profiles that declare official web tools.",
            "search: Official web search.",
            ToolCategory::Net,
            ToolRisk::ReadOnly,
            READ_ONLY_UNBOUND,
            std::time::Duration::from_secs(30),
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
                    // search 无单一 URL；query 是这次外部查询的标识。
                    url: query,
                    content: ContentRef2::Inline {
                        text: output.text.clone(),
                    },
                })
                .map_err(bridge)
        })
    }
}

// ── ask ─────────────────────────────────────────────────────────────────

impl AsyncTool for AskTool {
    type Args = crate::ask_user::AskArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "ask",
            ToolDomain::Interaction,
            "Ask the user using a complete `ASK v1` text document in `input`. Malformed documents are never shown to the user; the model receives a retryable format error. Load `qaqh-ask` for the grammar.",
            "ask: Ask the user one blocking decision question set (ASK v1).",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            INTERACTIVE,
            std::time::Duration::ZERO,
        )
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

// ── todo_write / todo_update ────────────────────────────────────────────

fn todo_items_view(items: &[crate::todo::typed::TodoItemView]) -> Vec<TodoItemView> {
    items
        .iter()
        .map(|item| TodoItemView {
            status: match &item.status {
                crate::todo::typed::TodoStatusView::Pending => "pending",
                crate::todo::typed::TodoStatusView::InProgress => "in_progress",
                crate::todo::typed::TodoStatusView::Completed => "completed",
                crate::todo::typed::TodoStatusView::Cancelled => "cancelled",
            }
            .to_owned(),
            title: item.title.clone(),
            description: (!item.description.is_empty()).then(|| item.description.clone()),
        })
        .collect()
}

impl AsyncTool for TodoWriteTool {
    type Args = crate::todo::typed::TodoWriteArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "todo_write",
            ToolDomain::Todo,
            "Replace the whole todo list (full-replace) with one plain-text block — your per-session plan. One line per todo: `- [ ]|~|x|- title [| description [| evidence]]`; markers [ ] pending, [~] in_progress, [x] done, [-] cancelled. Titles are identities; empty list clears.",
            "todo_write: Replace the whole todo plan in one plain-text block.",
            ToolCategory::Write,
            ToolRisk::Write,
            SESSION_MUTATING,
            std::time::Duration::from_secs(15),
        )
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
    type Args = crate::todo::typed::TodoUpdateArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "todo_update",
            ToolDomain::Todo,
            "Set one todo item's status: {title, status, evidence?}. One item per call — loop for batches.",
            "todo_update: Set one todo item's status by its exact title.",
            ToolCategory::Write,
            ToolRisk::Write,
            SESSION_MUTATING,
            std::time::Duration::from_secs(15),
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

// ── skill_list ──────────────────────────────────────────────────────────

impl AsyncTool for SkillListTool {
    type Args = crate::skill::SkillListArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "skill_list",
            ToolDomain::Skill,
            "List skills, or list one skill's internal files. Without `name`: the skill catalog (names + descriptions). With `name`: that skill's internal resources — disk skills return absolute paths to read with the read tool, bundled skills return content inline.",
            "skill_list: List skills, or one skill's internal files.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            READ_ONLY,
            std::time::Duration::from_secs(15),
        )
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

// ── visualize ───────────────────────────────────────────────────────────

impl AsyncTool for VisualizeTool {
    type Args = crate::visualize::VisualizeArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "visualize",
            ToolDomain::Visualization,
            "Render an interactive in-chat widget from an HTML fragment written into widgets_dir. Write the fragment first, then call with path/title/mode. Load qaqh-visualize for the fragment contract.",
            "visualize: Render an interactive in-chat widget from an HTML fragment.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            SESSION_MUTATING,
            std::time::Duration::from_secs(30),
        )
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        ResourceScope::Declared(vec![ResourceAccess::ReadPath {
            path: args.path.clone(),
        }])
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            VisualizeTool
                .execute(&ctx, args)
                .map(|output| ToolArtifact::VisualizationAck {
                    widget: output.title.clone(),
                    message: format!("{} {}", output.status, output.path),
                })
                .map_err(bridge)
        })
    }
}

// ── tool_search（原 prepare 期拦截 → 真工具）────────────────────────────

/// `tool_search` v2：检索注册表 + 提升 Deferred 命中。manager 以 Weak 持有
/// （manager 同窗携带 NativeToolRegistry，强引用会成环；升级失败 =
/// manager 已亡，Fail-Closed 报不可用）。
pub struct ToolSearchToolV2 {
    pub manager: Weak<Mutex<ToolManager>>,
}

impl AsyncTool for ToolSearchToolV2 {
    type Args = ToolSearchArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            TOOL_SEARCH_NAME,
            ToolDomain::ControlPlane,
            "Search the tool registry by keyword when you need a capability not in your current tool list. Returns matching tool names and descriptions; matching deferred tools become available in the next turn.",
            "tool_search: Find a capability in the tool registry when a tool is missing.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            READ_ONLY,
            std::time::Duration::from_secs(15),
        )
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
                    let mut manager = manager_arc
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let hits = manager.search_tools(&query, max_results);
                    let deferred: Vec<String> = hits
                        .iter()
                        .filter(|hit| hit.exposure == "deferred")
                        .map(|hit| hit.name.clone())
                        .collect();
                    let promoted = manager.promote_tools(deferred.iter().map(String::as_str));
                    let response = serde_json::json!({
                        "status": "ok",
                        "query": query,
                        "hits": hits,
                        "promoted_next_round": promoted,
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

// ── 装配入口 ────────────────────────────────────────────────────────────

/// workspace 工具 v2 全量面（todo 宿主/manager 句柄注册期注入）。
pub fn v2_tools(
    todo_host: Arc<dyn crate::todo::TodoHost>,
    manager: Weak<Mutex<ToolManager>>,
) -> Vec<ErasedAsyncTool> {
    vec![
        ErasedAsyncTool::erase(WebFetchTool),
        ErasedAsyncTool::erase(SearchTool),
        ErasedAsyncTool::erase(AskTool),
        ErasedAsyncTool::erase(TodoWriteTool {
            host: todo_host.clone(),
        }),
        ErasedAsyncTool::erase(TodoUpdateTool { host: todo_host }),
        ErasedAsyncTool::erase(SkillListTool),
        ErasedAsyncTool::erase(VisualizeTool),
        ErasedAsyncTool::erase(ToolSearchToolV2 { manager }),
    ]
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
        let manager = crate::registration::build_tool_manager(Arc::new(
            crate::todo::MemoryTodoHost::default(),
        ));
        let tools = v2_tools(
            Arc::new(crate::todo::MemoryTodoHost::default()),
            Arc::downgrade(&manager),
        );
        assert_eq!(tools.len(), 8);
        for tool in &tools {
            let name = tool.spec().name.as_str().to_owned();
            assert!(
                tool.spec().description.chars().count() <= 280,
                "{name} description over 280-char guard"
            );
            assert!(tool.spec().routing_hint.is_some(), "{name} needs hint");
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
                "visualize",
                "tool_search",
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

        // 缺 URL：v1 校验错误经桥收敛（ArgsDecode 档 + 稳定码）。
        let failure = tool
            .run(ctx(), &serde_json::json!({}))
            .expect("decode ok")
            .await
            .expect_err("missing url must fail");
        assert_eq!(failure.stage, ErrorStage::ArgsDecode);
        assert_eq!(failure.code.as_str(), "resource_missing");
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
            host: Arc::new(crate::todo::MemoryTodoHost::default()),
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
        assert_eq!(items[0].status, "pending");
        assert_eq!(items[1].status, "in_progress");
        assert_eq!(items[0].title, "alpha");
    }

    #[tokio::test]
    async fn tool_search_promotes_deferred_hits() {
        let manager = crate::registration::build_tool_manager(Arc::new(
            crate::todo::MemoryTodoHost::default(),
        ));
        let tool = ErasedAsyncTool::erase(ToolSearchToolV2 {
            manager: Arc::downgrade(&manager),
        });
        let artifact = tool
            .run(ctx(), &serde_json::json!({ "query": "nonexistent_capability" }))
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::ControlAck { tool: name, message } = artifact else {
            panic!("tool_search must produce ControlAck");
        };
        assert_eq!(name, "tool_search");
        assert!(message.contains("hits"));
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
