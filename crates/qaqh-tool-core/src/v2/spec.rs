//! `AsyncTool` v4.9 契约：单源自声明 + 类型擦除执行面（ADR-0049 §决策四/§决策六）。
//!
//! 每个工具经 [`AsyncTool::spec`] 一处声明全部元数据（名称、领域分组、电报体
//! 描述、`routing_hint`、权限、风险、并发能力、输出预算与超时），物理取代
//! v4.9 之前的 5 张分散旁表（capabilities 硬编码表、展示投影旁表、
//! 按名匹配的 fold 表、finalize 硬编码统计等，均已随 ADR-0049 P4-4 处决）。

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

/// 工具执行 Future：原生 `Pin<Box<dyn Future + Send>>`，零 `block_in_place`。
pub type BoxToolFuture = Pin<Box<dyn Future<Output = Result<ToolArtifact, ToolFailure>> + Send>>;

/// 把同步阻塞工具体隔离到 Tokio blocking 池执行，防止长耗时磁盘/子进程/阻塞宿主占死 async worker。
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

/// 领域分组（路由与审计归属；与权限类别正交）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolDomain {
    /// 文件读改（read/write/edit/apply_patch/copy_range/delete/confirm_apply/read_image）。
    File,
    /// 检索（grep/glob）。
    Search,
    /// 进程与 Shell（exec_command/write_stdin）。
    Process,
    /// Git worktree 五件。
    Worktree,
    /// 子代理协作（spawn/send/wait/list/interrupt）。
    Subagent,
    /// 共享任务板（task_*）。
    TaskBoard,
    /// 目标追踪（goal_*）。
    Goal,
    /// 会话内 todo。
    Todo,
    /// 用户交互（ask）。
    Interaction,
    /// 外部信息（web_fetch/search）。
    Web,
    /// 技能目录（skill_list）。
    Skill,
    /// 可视化（visualize）。
    Visualization,
    /// MCP 双网关（mcp_list/mcp_call）。
    Mcp,
    /// 控制面（handoff/session_title/tool_search）。
    ControlPlane,
}

/// 单源自声明元数据（`v4.9` 工具描述唯一事实源）。
#[derive(Debug, Clone)]
pub struct ToolSpec {
    /// 规范名（唯一查找键）。
    pub name: ToolName,
    /// 领域分组。
    pub domain: ToolDomain,
    /// 电报体描述（预算 ≤ 220 字符；注册闸按 P4-0 守卫的 280 红线硬校验）。
    pub description: String,
    /// 一行「痛点 → 工具」提示：直供系统提示词 Layer 2 路由表自动生成。
    pub routing_hint: Option<String>,
    /// 权限类别（权限决策输入，沿用 `qaqh_types::policy` 单源）。
    pub category: ToolCategory,
    /// 安全档位。
    pub risk: ToolRisk,
    /// 编排能力声明（并发/取消/幂等；`Opaque` 资源边界在调度期强制独占）。
    pub capabilities: ToolCapabilities,
    /// 输出预算。
    pub output_budget: OutputBudget,
    /// 默认超时。
    pub default_timeout: Duration,
}

/// 纯血异步工具 trait（v4.9 唯一工具实现面）。
///
/// - 强类型 [`AsyncTool::Args`] 解码由 [`ErasedAsyncTool`] 统一 Fail-Closed；
/// - [`AsyncTool::resources`] 从**强类型参数**声明三态资源边界——编译期杜绝
///   旧 `extract_files_affected` 从裸 JSON 猜键名的路径；
/// - [`AsyncTool::run`] 产出单源 [`ToolArtifact`] 或准确 [`ToolFailure`]。
pub trait AsyncTool: Send + Sync + 'static {
    /// 强类型参数（wire JSON 解码目标；`deny_unknown_fields` 由类型自声明）。
    type Args: DeserializeOwned;

    /// 静态元数据单源声明。
    fn spec(&self) -> ToolSpec;

    /// 从强类型参数声明三态资源边界。
    fn resources(&self, args: &Self::Args) -> ResourceScope;

    /// 执行：产出单源强类型事实或准确失败。
    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture;
}

/// 类型擦除执行面（调度器唯一可见形态）。
///
/// wire 参数（`serde_json::Value`）在边界处一次性强类型解码；解码失败即
/// `ArgsDecode / FieldViolation`，绝不让半解码参数进入执行器。
pub struct ErasedAsyncTool {
    spec: ToolSpec,
    /// 参数 schema（v4.9 P4-4：由 `Args` 类型生成的单一事实源；取代 v1 meta 手拼）。
    input_schema: serde_json::Value,
    run: ErasedRun,
    resources: ErasedResources,
}

type ErasedRun = Arc<
    dyn Fn(Arc<ToolCallContext>, &serde_json::Value) -> Result<BoxToolFuture, ToolFailure>
        + Send
        + Sync,
>;
type ErasedResources = Arc<dyn Fn(&serde_json::Value) -> ResourceScope + Send + Sync>;

impl ErasedAsyncTool {
    /// 从强类型工具擦除构造。
    ///
    /// P4-4：`Args: JsonSchema` 成为擦除边界约束——参数 schema 在擦除期由类型
    /// 一次性生成（`tool_api::schema::schema_of`），注册面 defs 由此单源投影，
    /// v1 `TypedTool::meta` 手拼路径物理消失。
    pub fn erase<T: AsyncTool<Args: schemars::JsonSchema>>(tool: T) -> Self {
        let spec = tool.spec();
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
            Arc::new(move |raw| match serde_json::from_value::<T::Args>(raw.clone()) {
                Ok(args) => tool.resources(&args),
                // 解码失败时资源边界按最保守档（独占调度 + 审计由 run 侧的
                // ArgsDecode 失败收口）；此处只影响调度档位。
                Err(_) => ResourceScope::Opaque(OpaqueBoundary::ProgrammaticSubcalls),
            })
        };
        Self {
            spec,
            input_schema,
            run,
            resources,
        }
    }

    /// 静态元数据视图。
    pub fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    /// 参数 schema（`Args` 类型生成；模型面 defs 与授权校验共用）。
    pub fn input_schema(&self) -> &serde_json::Value {
        &self.input_schema
    }

    /// 资源边界声明（wire 参数形态）。
    pub fn resources(&self, raw: &serde_json::Value) -> ResourceScope {
        (self.resources)(raw)
    }

    /// 解码并派发执行。
    pub fn run(
        &self,
        ctx: Arc<ToolCallContext>,
        raw: &serde_json::Value,
    ) -> Result<BoxToolFuture, ToolFailure> {
        (self.run)(ctx, raw)
    }
}

/// 强类型解码边界：失败即 `ArgsDecode / FieldViolation`（Fail-Closed）。
fn decode_args<A: DeserializeOwned>(raw: &serde_json::Value) -> Result<A, ToolFailure> {
    serde_json::from_value::<A>(raw.clone()).map_err(|error| {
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

    /// 注册/调度/冻结面测试桩：`Value` 参数、零资源、ControlAck 产出。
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
                routing_hint: Some(format!("{}: stub hint", self.name)),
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
                    routing_hint: None,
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
}
