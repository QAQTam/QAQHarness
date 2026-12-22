
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;

use crate::tool_api::{OutputBudget, ToolCallContext, ToolCapabilities, ToolName};
use crate::{ToolRisk, permission::ToolCategory};

use super::artifact::ToolArtifact;
use super::failure::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};
use super::scope::{OpaqueBoundary, ResourceScope};

pub type BoxToolFuture = Pin<Box<dyn Future<Output = Result<ToolArtifact, ToolFailure>> + Send>>;

pub fn spawn_blocking_tool<F>(work: F) -> BoxToolFuture
where
    F: FnOnce() -> Result<ToolArtifact, ToolFailure> + Send + 'static,
{
    Box::pin(async move {
        match tokio::task::spawn_blocking(work).await {
            Ok(result) => result,
            Err(join_error) => Err(ToolFailure::new(
                ErrorStage::Execution,
                ToolErrorCode::io_fault(),
                ErrorDetail::IoFault {
                    reason: format!("blocking tool worker join failed: {join_error}"),
                },
            )),
        }
    })
}

pub fn inject_description_property(schema: &mut serde_json::Value, with_hint: bool) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };
    let Some(props) = obj.get_mut("properties").and_then(|p| p.as_object_mut()) else {
        return;
    };
    props.entry("description".to_string()).or_insert_with(|| {
        if with_hint {
            serde_json::json!({
                "type": "string",
                "description": "Short summary of what this call does."
            })
        } else {
            serde_json::json!({
                "type": "string"
            })
        }
    });
}

pub fn strip_description(raw: &serde_json::Value) -> serde_json::Value {
    let mut cleaned = raw.clone();
    if let Some(obj) = cleaned.as_object_mut() {
        obj.remove("description");
    }
    cleaned
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolDomain {

    File,

    Search,

    Process,

    Worktree,

    Subagent,

    TaskBoard,

    Goal,

    Todo,

    Interaction,

    Web,

    Skill,

    Visualization,

    Mcp,

    ControlPlane,
}

#[derive(Debug, Clone)]
pub struct ToolSpec {

    pub name: ToolName,

    pub domain: ToolDomain,

    pub description: String,

    pub category: ToolCategory,

    pub risk: ToolRisk,

    pub capabilities: ToolCapabilities,

    pub output_budget: OutputBudget,

    pub default_timeout: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToolModeMembership {
    pub ptc_wrapped: bool,
    pub standard_direct: bool,
    pub minimal: bool,
    pub minimal_b: bool,
    pub minimal_c: bool,
}

impl ToolModeMembership {
    pub const NONE: Self = Self {
        ptc_wrapped: false,
        standard_direct: false,
        minimal: false,
        minimal_b: false,
        minimal_c: false,
    };

    pub const fn matches_preset(self, mode: &str) -> bool {
        match mode.as_bytes() {
            b"minimal" => self.minimal,
            b"minimal:b" => self.minimal_b,
            b"minimal:c" => self.minimal_c,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolDisplayMeta {
    pub icon: qaqh_protocol::ToolIcon,
    pub label_active: &'static str,
    pub label_done: &'static str,
}

impl ToolDisplayMeta {
    pub const fn new(
        icon: qaqh_protocol::ToolIcon,
        label_active: &'static str,
        label_done: &'static str,
    ) -> Self {
        Self {
            icon,
            label_active,
            label_done,
        }
    }

    pub const fn default_for(domain: ToolDomain, category: ToolCategory) -> Self {
        use qaqh_protocol::ToolIcon;
        match domain {
            ToolDomain::File => match category {
                ToolCategory::Read => Self::new(ToolIcon::FolderOpen, "翻阅文件", "已读取文件"),
                _ => Self::new(ToolIcon::Edit, "改写文件", "已编辑文件"),
            },
            ToolDomain::Search => Self::new(ToolIcon::Search, "检索内容", "已检索内容"),
            ToolDomain::Process => Self::new(ToolIcon::Terminal, "运行命令", "已执行命令"),
            ToolDomain::Worktree => Self::new(ToolIcon::GitBranch, "处理工作树", "已处理工作树"),
            ToolDomain::Subagent => Self::new(ToolIcon::Users, "协同队友", "已协同队友"),
            ToolDomain::TaskBoard => Self::new(ToolIcon::ListChecks, "更新任务板", "已更新任务板"),
            ToolDomain::Goal => Self::new(ToolIcon::ListChecks, "处理目标", "已处理目标"),
            ToolDomain::Todo => Self::new(ToolIcon::ListChecks, "同步待办清单", "已更新待办"),
            ToolDomain::Interaction => Self::new(ToolIcon::MessageSquare, "等待用户确认", "用户已回答"),
            ToolDomain::Web => Self::new(ToolIcon::Globe, "查阅网页", "已查阅网页"),
            ToolDomain::Skill => Self::new(ToolIcon::Wrench, "查看技能", "已查看技能"),
            ToolDomain::Visualization => Self::new(ToolIcon::Sparkles, "更新界面", "已更新界面"),
            ToolDomain::Mcp => Self::new(ToolIcon::Blocks, "调用扩展工具", "已调用扩展工具"),
            ToolDomain::ControlPlane => Self::new(ToolIcon::Sliders, "处理工具调度", "已处理工具调度"),
        }
    }
}

pub trait AsyncTool: Send + Sync + 'static {

    type Args: DeserializeOwned;

    fn spec(&self) -> ToolSpec;

    fn search_tags(&self) -> &'static [&'static str] {
        &[]
    }

    fn display_meta(&self) -> ToolDisplayMeta {
        let spec = self.spec();
        ToolDisplayMeta::default_for(spec.domain, spec.category)
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership::NONE
    }

    fn auto_approve(&self) -> bool {
        false
    }

    fn permission_category(&self, _args: &Self::Args) -> ToolCategory {
        self.spec().category
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope;

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture;
}

pub struct ErasedAsyncTool {
    spec: ToolSpec,

    input_schema: serde_json::Value,
    search_tags: &'static [&'static str],
    display_meta: ToolDisplayMeta,
    mode_membership: ToolModeMembership,
    auto_approve: bool,
    run: ErasedRun,
    resources: ErasedResources,
    permission_category: ErasedPermissionCategory,
}

type ErasedRun = Arc<
    dyn Fn(Arc<ToolCallContext>, &serde_json::Value) -> Result<BoxToolFuture, ToolFailure>
        + Send
        + Sync,
>;
type ErasedResources = Arc<dyn Fn(&serde_json::Value) -> ResourceScope + Send + Sync>;
type ErasedPermissionCategory = Arc<dyn Fn(&serde_json::Value) -> ToolCategory + Send + Sync>;

impl ErasedAsyncTool {

    pub fn erase<T: AsyncTool<Args: schemars::JsonSchema>>(tool: T) -> Self {
        let spec = tool.spec();
        let search_tags = tool.search_tags();
        let display_meta = tool.display_meta();
        let mode_membership = tool.mode_membership();
        let auto_approve = tool.auto_approve();
        let fallback_category = spec.category;
        let input_schema = crate::tool_api::schema::schema_of::<T::Args>();
        let tool = Arc::new(tool);
        let run: ErasedRun = {
            let tool = Arc::clone(&tool);
            Arc::new(move |ctx, raw| {
                let args: T::Args = decode_args(raw)?;
                Ok(tool.run(ctx, args))
            })
        };
        let resources: ErasedResources = {
            let tool = Arc::clone(&tool);
            Arc::new(move |raw| match serde_json::from_value::<T::Args>(strip_description(raw)) {
                Ok(args) => tool.resources(&args),

                Err(_) => ResourceScope::Opaque(OpaqueBoundary::ProgrammaticSubcalls),
            })
        };
        let permission_category: ErasedPermissionCategory = {
            let tool = Arc::clone(&tool);
            Arc::new(move |raw| match serde_json::from_value::<T::Args>(strip_description(raw)) {
                Ok(args) => tool.permission_category(&args),
                Err(_) => fallback_category,
            })
        };
        Self {
            spec,
            input_schema,
            search_tags,
            display_meta,
            mode_membership,
            auto_approve,
            run,
            resources,
            permission_category,
        }
    }

    pub fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    pub fn search_tags(&self) -> &'static [&'static str] {
        self.search_tags
    }

    pub fn display_meta(&self) -> ToolDisplayMeta {
        self.display_meta
    }

    pub fn mode_membership(&self) -> ToolModeMembership {
        self.mode_membership
    }

    pub fn auto_approve(&self) -> bool {
        self.auto_approve
    }

    pub fn input_schema(&self) -> &serde_json::Value {
        &self.input_schema
    }

    pub fn resources(&self, raw: &serde_json::Value) -> ResourceScope {
        (self.resources)(raw)
    }

    pub fn permission_category(&self, raw: &serde_json::Value) -> ToolCategory {
        (self.permission_category)(raw)
    }

    pub fn run(
        &self,
        ctx: Arc<ToolCallContext>,
        raw: &serde_json::Value,
    ) -> Result<BoxToolFuture, ToolFailure> {
        (self.run)(ctx, raw)
    }
}

fn decode_args<A: DeserializeOwned>(raw: &serde_json::Value) -> Result<A, ToolFailure> {
    serde_json::from_value::<A>(strip_description(raw)).map_err(|error| {
        ToolFailure::new(
            ErrorStage::ArgsDecode,
            ToolErrorCode::field_violation(),
            ErrorDetail::FieldViolation {
                field: "<body>".to_string(),
                reason: error.to_string(),
            },
        )
        .with_hint("Resend the tool call with a complete, schema-valid arguments object.")
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) struct StubTool {
        pub name: String,
        pub scope: ResourceScope,
    }

    impl AsyncTool for StubTool {
        type Args = serde_json::Value;

        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: ToolName::new(&self.name).expect("stub name must be valid"),
                domain: ToolDomain::ControlPlane,
                description: format!("stub tool {}", self.name),
                category: crate::permission::ToolCategory::Read,
                risk: ToolRisk::ReadOnly,
                capabilities: ToolCapabilities::default(),
                output_budget: OutputBudget::default(),
                default_timeout: Duration::from_secs(5),
            }
        }

        fn resources(&self, _args: &Self::Args) -> ResourceScope {
            self.scope.clone()
        }

        fn run(&self, _ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
            Box::pin(async move {
                Ok(ToolArtifact::ControlAck {
                    tool: "stub".to_string(),
                    message: args.to_string(),
                })
            })
        }
    }

    pub(crate) fn stub_tool_named(name: &str) -> ErasedAsyncTool {
        ErasedAsyncTool::erase(StubTool {
            name: name.to_string(),
            scope: ResourceScope::None,
        })
    }

    #[test]
    fn erased_decode_failure_is_argsdecode_field_violation() {
        struct StrictTool;
        impl AsyncTool for StrictTool {
            type Args = StrictArgs;
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: ToolName::new("strict").expect("valid"),
                    domain: ToolDomain::ControlPlane,
                    description: "strict decoder stub".to_string(),
                    category: crate::permission::ToolCategory::Read,
                    risk: ToolRisk::ReadOnly,
                    capabilities: ToolCapabilities::default(),
                    output_budget: OutputBudget::default(),
                    default_timeout: Duration::from_secs(1),
                }
            }
            fn resources(&self, _args: &Self::Args) -> ResourceScope {
                ResourceScope::None
            }
            fn run(&self, _ctx: Arc<ToolCallContext>, _args: Self::Args) -> BoxToolFuture {
                Box::pin(async {
                    Ok(ToolArtifact::ControlAck {
                        tool: "strict".to_string(),
                        message: "ok".to_string(),
                    })
                })
            }
        }
        #[derive(serde::Deserialize, schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct StrictArgs {
            #[allow(dead_code)]
            expected: String,
        }

        let tool = ErasedAsyncTool::erase(StrictTool);
        let error = match tool.run(
            Arc::new(crate::v2::tests::stub_context()),
            &serde_json::json!({ "unexpected": true }),
        ) {
            Err(error) => error,
            Ok(_) => panic!("unexpected field must fail decode"),
        };
        assert_eq!(error.stage, ErrorStage::ArgsDecode);
        assert!(matches!(
            error.detail,
            ErrorDetail::FieldViolation { .. }
        ));
        assert!(error.recovery_hint.is_some());
    }

    #[test]
    fn erased_decode_accepts_injected_description_with_deny_unknown_fields() {
        struct StrictTool;
        impl AsyncTool for StrictTool {
            type Args = StrictArgs;
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: ToolName::new("strict_description").expect("valid"),
                    domain: ToolDomain::ControlPlane,
                    description: "strict decoder description stub".to_string(),
                    category: crate::permission::ToolCategory::Read,
                    risk: ToolRisk::ReadOnly,
                    capabilities: ToolCapabilities::default(),
                    output_budget: OutputBudget::default(),
                    default_timeout: Duration::from_secs(1),
                }
            }
            fn resources(&self, _args: &Self::Args) -> ResourceScope {
                ResourceScope::None
            }
            fn run(&self, _ctx: Arc<ToolCallContext>, _args: Self::Args) -> BoxToolFuture {
                Box::pin(async {
                    Ok(ToolArtifact::ControlAck {
                        tool: "strict_description".to_string(),
                        message: "ok".to_string(),
                    })
                })
            }
        }
        #[derive(serde::Deserialize, schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct StrictArgs {
            #[allow(dead_code)]
            expected: String,
        }

        let tool = ErasedAsyncTool::erase(StrictTool);
        let mut bare_schema = tool.input_schema().clone();
        inject_description_property(&mut bare_schema, false);
        assert_eq!(
            bare_schema["properties"]["description"],
            serde_json::json!({ "type": "string" })
        );
        let mut hinted_schema = tool.input_schema().clone();
        inject_description_property(&mut hinted_schema, true);
        assert!(hinted_schema["properties"]["description"]["description"].is_string());
        assert_eq!(bare_schema["additionalProperties"], serde_json::json!(false));
        assert!(
            tool.run(
                Arc::new(crate::v2::tests::stub_context()),
                &serde_json::json!({ "expected": "ok", "description": "测试摘要" }),
            )
            .is_ok()
        );
    }
}
