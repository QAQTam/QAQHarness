//! v4.9 P4-3：worktree 工具面的 `AsyncTool` v2 迁移（ADR-0049 §决策四）。
//!
//! 与 qaqh-file-tools/src/v2.rs 同款先例：每个工具在同一 struct 上实现
//! [`AsyncTool`]——`spec()` 单源自声明元数据（描述/类别/风险/超时逐字沿用
//! v1 [`TypedTool::meta`]，`routing_hint` 逐字沿用 prompt.rs Layer 2 路由表）、
//! `resources()` 声明 [`ResourceScope::None`]（五件均无路径参数；写类风险由
//! `spec.risk` 承担调度串行）、`run()` 全限定复用 v1 [`TypedTool::run`] 业务
//! 逻辑并把输出收敛为封闭 [`ToolArtifact::WorktreeOp`]（失败经
//! `to_v2_failure` 桥映射）。v1 执行体是同步函数，
//! `Box::pin(std::future::ready(...))` 收口，零 `block_in_place`。
//!
//! artifact 字段来源（以 v1 Output struct 实际字段为准，读不到的诚实 `None`）：
//! - `list`：`GitxWorktreeListResult` 只有计数视图 → id/branch 皆 `None`，
//!   summary 沿用 v1 display 一行摘要；
//! - `create`：`GitxWorktreeCreateResult.worktree` 携带 id/branch/path；
//! - `bind`：`WorktreeBindingView` 不含 id（由调用方 args 持有）→
//!   `worktree_id` 在 run 前从强类型参数捕获；
//! - `unbind`：`GitxWorktreeUnbindResult` 只有 `unbound: bool`；
//! - `remove`：`GitxWorktreeRemoveResult` 只有 `removed: bool` →
//!   `worktree_id` 同样自 args 捕获。
//!
//! P4-4 删除 v1 trait 后，本文件成为 worktree 工具的唯一实现面。

use std::sync::Arc;
use std::time::Duration;

use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::tool_api::{
    Concurrency, OutputBudget, ToolCapabilities, ToolName, TypedTool,
};
use qaqh_tool_core::v2::artifact::WorktreeOpKind;
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ErasedAsyncTool, ResourceScope, ToolArtifact, ToolDomain,
    ToolFailure, ToolSpec,
};
use qaqh_tool_core::{ToolCallContext, ToolExecutionError, ToolRisk};

use crate::tools::{
    GitxHost, WorktreeBindArgs, WorktreeBindTool, WorktreeCreateArgs, WorktreeCreateTool,
    WorktreeListArgs, WorktreeListTool, WorktreeRemoveArgs, WorktreeRemoveTool,
    WorktreeUnbindArgs, WorktreeUnbindTool,
};

// ── 能力常量（与 tool_capabilities 迁移表同型档；守卫测试防漂移）──────────
//
// 迁移表只覆盖 20 个核心词表工具，worktree 五件不在其中
// （`builtin_capabilities(name)` 返回 `None`）：本地常量按表内 READ_ONLY /
// MUTATING 档同型声明即 spec 侧真值，P4-4 删表后成为唯一事实源。守卫测试
// 对「表内条目」逐项断言相等，对表外条目钉住档位形状。

/// 只读清单（worktree_list）：可并行、幂等、workspace 绑定（表内 READ_ONLY 同型）。
const WORKTREE_READ: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Parallel,
    streaming: false,
    cancel_grace: Duration::from_secs(1),
    idempotent: true,
    workspace_bound: true,
    interactive: false,
    image_output: false,
};

/// 写类（create/bind/unbind/remove）：串行、非幂等、workspace 绑定（表内 MUTATING 同型）。
const WORKTREE_MUTATING: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Serial,
    streaming: false,
    cancel_grace: Duration::from_secs(1),
    idempotent: false,
    workspace_bound: true,
    interactive: false,
    image_output: false,
};

/// spec 构造（描述沿用 v1 meta 电报体；hint 沿用 prompt.rs Layer 2 路由表）。
#[allow(clippy::too_many_arguments)]
fn spec_of(
    name: &'static str,
    domain: ToolDomain,
    description: &'static str,
    routing_hint: &'static str,
    category: ToolCategory,
    risk: ToolRisk,
    capabilities: ToolCapabilities,
    default_timeout: Duration,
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

/// v2 失败桥：v1 `ToolExecutionError` → 冻结 [`ToolFailure`]。
fn run_v1<T: TypedTool>(
    tool: &T,
    ctx: &Arc<ToolCallContext>,
    args: T::Args,
) -> Result<T::Output, ToolFailure> {
    TypedTool::run(tool, ctx, args).map_err(|error: ToolExecutionError| error.to_v2_failure())
}

// ── worktree_list ───────────────────────────────────────────────────────

impl AsyncTool for WorktreeListTool {
    type Args = WorktreeListArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "worktree_list",
            ToolDomain::Worktree,
            "List git worktrees of this session's source workspace: managed entries (id, branch, \
             path, owning session, missing-dir state) plus unmanaged linked worktrees. Call this \
             before create/bind/remove to discover worktree ids and see which session owns what.",
            "worktree_list: List git worktrees before create/bind/remove.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            WORKTREE_READ,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let result = run_v1(self, &ctx, args).map(|output| ToolArtifact::WorktreeOp {
            op: WorktreeOpKind::Listed,
            worktree_id: None,
            branch: None,
            // summary 沿用 v1 display 的一行摘要。
            summary: format!(
                "{} managed worktrees, {} unmanaged",
                output.result.worktrees.len(),
                output.result.unmanaged_paths.len()
            ),
        });
        Box::pin(std::future::ready(result))
    }
}

// ── worktree_create ─────────────────────────────────────────────────────

impl AsyncTool for WorktreeCreateTool {
    type Args = WorktreeCreateArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "worktree_create",
            ToolDomain::Worktree,
            "Create a git worktree: new branch `branch_name` (must not exist) checked out from \
             `base_ref` (default HEAD) into the source workspace's .qaqh/worktree pool. Prefer \
             worktrees for parallel or high-risk work (long builds, speculative refactors) to \
             keep the main checkout clean. attach=true binds THIS session immediately so file \
             operations run in the worktree from the next turn; attach=false only creates it \
             for later assignment.",
            "worktree_create: Create a linked worktree with a new branch for risky or parallel work.",
            ToolCategory::Write,
            ToolRisk::Write,
            WORKTREE_MUTATING,
            Duration::from_secs(120),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        // id/branch/path 来自输出本体，无需预捕获 args。
        let result = run_v1(self, &ctx, args).map(|output| ToolArtifact::WorktreeOp {
            op: WorktreeOpKind::Created,
            worktree_id: Some(output.result.worktree.id.clone()),
            branch: Some(output.result.worktree.branch.clone()),
            summary: format!(
                "{} → {}",
                output.result.worktree.branch, output.result.worktree.path
            ),
        });
        Box::pin(std::future::ready(result))
    }
}

// ── worktree_bind ───────────────────────────────────────────────────────

impl AsyncTool for WorktreeBindTool {
    type Args = WorktreeBindArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "worktree_bind",
            ToolDomain::Worktree,
            "Bind THIS session to a managed worktree (id from worktree_list). From the next \
             turn, file operations and exec run inside the worktree while .qaqh artifacts stay \
             anchored to the source workspace. A session holds at most one worktree binding - \
             call worktree_unbind first to switch. The switch only lands at turn boundaries; \
             running exec sessions keep their own working directory.",
            "worktree_bind: Bind this session to a worktree; file ops run there from the next turn.",
            ToolCategory::Write,
            ToolRisk::Write,
            WORKTREE_MUTATING,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        // args 随 v1 run 消费；binding 视图不含 id，先从强类型参数捕获。
        let worktree_id = args.worktree_id.clone();
        let result = run_v1(self, &ctx, args).map(move |output| ToolArtifact::WorktreeOp {
            op: WorktreeOpKind::Bound,
            worktree_id: Some(worktree_id),
            branch: Some(output.binding.branch.clone()),
            summary: format!(
                "{} @ {}",
                output.binding.branch, output.binding.worktree_root
            ),
        });
        Box::pin(std::future::ready(result))
    }
}

// ── worktree_unbind ─────────────────────────────────────────────────────

impl AsyncTool for WorktreeUnbindTool {
    type Args = WorktreeUnbindArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "worktree_unbind",
            ToolDomain::Worktree,
            "Release this session's worktree binding (idempotent: unbound=false when nothing \
             was bound). From the next turn, file operations run in the source workspace again. \
             The worktree keeps its content; use worktree_remove to delete it.",
            "worktree_unbind: Release this session's worktree binding.",
            ToolCategory::Write,
            ToolRisk::Write,
            WORKTREE_MUTATING,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let result = run_v1(self, &ctx, args).map(|output| ToolArtifact::WorktreeOp {
            op: WorktreeOpKind::Unbound,
            worktree_id: None,
            branch: None,
            summary: if output.result.unbound {
                "binding released".to_owned()
            } else {
                "session had no worktree binding".to_owned()
            },
        });
        Box::pin(std::future::ready(result))
    }
}

// ── worktree_remove ─────────────────────────────────────────────────────

impl AsyncTool for WorktreeRemoveTool {
    type Args = WorktreeRemoveArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "worktree_remove",
            ToolDomain::Worktree,
            "Delete a managed worktree (id from worktree_list). Refused when the worktree has \
             uncommitted changes unless force=true; a session-requested removal requires owning \
             the worktree. A session bound to the removed worktree falls back to the source \
             workspace on its next turn.",
            "worktree_remove: Delete a managed worktree.",
            ToolCategory::Write,
            ToolRisk::Destructive,
            WORKTREE_MUTATING,
            Duration::from_secs(120),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let worktree_id = args.worktree_id.clone();
        let result = run_v1(self, &ctx, args).map(move |_| ToolArtifact::WorktreeOp {
            op: WorktreeOpKind::Removed,
            worktree_id: Some(worktree_id),
            branch: None,
            summary: "worktree removed".to_owned(),
        });
        Box::pin(std::future::ready(result))
    }
}

// ── 装配入口 ────────────────────────────────────────────────────────────

/// worktree 工具 v2 全量面（注册顺序与 v1 `tools::register` 一致）；
/// `GitxHost` 在注册期显式注入（v4.5 P2-1b，与 v1 `register` 同参形状）。
pub fn v2_tools(host: Arc<dyn GitxHost>) -> Vec<ErasedAsyncTool> {
    vec![
        ErasedAsyncTool::erase(WorktreeListTool {
            host: Arc::clone(&host),
        }),
        ErasedAsyncTool::erase(WorktreeCreateTool {
            host: Arc::clone(&host),
        }),
        ErasedAsyncTool::erase(WorktreeBindTool {
            host: Arc::clone(&host),
        }),
        ErasedAsyncTool::erase(WorktreeUnbindTool {
            host: Arc::clone(&host),
        }),
        ErasedAsyncTool::erase(WorktreeRemoveTool { host }),
    ]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use qaqh_tool_core::permission::PermissionLevel;
    use qaqh_tool_core::tool_api::{CancellationToken, SandboxMode, SandboxSpec, ToolCallSource};
    use qaqh_tool_core::v2::{ErrorDetail, ErrorStage};
    use std::path::PathBuf;
    use std::process::Command;
    use tempfile::TempDir;

    /// 描述预算：280 红线（P4-0 注册闸）。worktree_create/worktree_bind 的
    /// v1 meta 电报体本身超线（427/377 字符）——P4-3 契约要求逐字沿用，
    /// 超线作为已知遗留违例钉住（本守卫确保没有第三个超线者）；P4-4 删
    /// v1 meta 时收敛。
    const KNOWN_OVER_BUDGET: [&str; 2] = ["worktree_bind", "worktree_create"];

    /// 建一个带单次提交的真实 git 仓库（与 tools.rs 测试同一前提：根
    /// `.gitignore` 含 `.qaqh/`，模拟 qaqh 托管仓）。
    fn init_repo() -> TempDir {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        std::fs::write(root.join(".gitignore"), ".qaqh/\n").unwrap();
        for args in [
            ["init", "-b", "main"],
            ["config", "user.name", "qaqh-test"],
            ["config", "user.email", "qaqh-test@example.com"],
        ] {
            let status = Command::new("git").current_dir(root).args(args).status().unwrap();
            assert!(status.success());
        }
        std::fs::write(root.join("README.md"), "hello\n").unwrap();
        let status = Command::new("git")
            .current_dir(root)
            .args(["add", "."])
            .status()
            .unwrap();
        assert!(status.success());
        let status = Command::new("git")
            .current_dir(root)
            .args(["commit", "-m", "init"])
            .status()
            .unwrap();
        assert!(status.success());
        dir
    }

    /// 测试宿主：全部会话映射到固定路径。
    struct RepoHost(PathBuf);

    impl GitxHost for RepoHost {
        fn source_workspace(&self, _session_id: &str) -> Option<PathBuf> {
            Some(self.0.clone())
        }
    }

    /// 空宿主：任何会话都没有工作区（覆盖 workspace_unbound 分支）。
    struct EmptyHost;

    impl GitxHost for EmptyHost {
        fn source_workspace(&self, _session_id: &str) -> Option<PathBuf> {
            None
        }
    }

    fn ctx(root: &std::path::Path) -> Arc<ToolCallContext> {
        Arc::new(ToolCallContext {
            call_id: "c1".to_owned(),
            session_id: "ses-main".to_owned(),
            workspace_root: root.to_path_buf(),
            permission_level: PermissionLevel::WorkspaceWrite,
            sandbox: SandboxMode::Main,
            sandbox_spec: SandboxSpec::disabled(),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation: CancellationToken::new(),
            progress: None,
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: ToolCallSource::Model,
        })
    }

    #[test]
    fn all_five_specs_declare_v1_meta_verbatim_with_capability_guard() {
        let host: Arc<dyn GitxHost> = Arc::new(RepoHost(PathBuf::from("/tmp/unused")));
        let tools = v2_tools(Arc::clone(&host));
        assert_eq!(tools.len(), 5);
        let metas: Vec<(&ErasedAsyncTool, _)> = vec![
            (&tools[0], TypedTool::meta(&WorktreeListTool { host: Arc::clone(&host) })),
            (&tools[1], TypedTool::meta(&WorktreeCreateTool { host: Arc::clone(&host) })),
            (&tools[2], TypedTool::meta(&WorktreeBindTool { host: Arc::clone(&host) })),
            (&tools[3], TypedTool::meta(&WorktreeUnbindTool { host: Arc::clone(&host) })),
            (&tools[4], TypedTool::meta(&WorktreeRemoveTool { host: Arc::clone(&host) })),
        ];
        for (tool, v1_meta) in metas {
            let name = tool.spec().name.as_str().to_owned();
            // 描述/类别/风险/超时逐字沿用 v1 meta()。
            assert_eq!(
                tool.spec().description, v1_meta.description,
                "{name} description drift vs v1 meta"
            );
            assert_eq!(tool.spec().category, v1_meta.category);
            assert_eq!(tool.spec().risk, v1_meta.risk);
            assert_eq!(tool.spec().default_timeout, v1_meta.default_timeout);
            assert!(tool.spec().routing_hint.is_some(), "{name} needs a hint");
            assert_eq!(tool.spec().domain, ToolDomain::Worktree);
            // 能力漂移守卫：表内条目逐项相等；worktree 五件不在迁移表
            // （查表为 None），本地常量档位形状在下方逐项钉住。
            match qaqh_tool_core::builtin_capabilities(&name) {
                Some(expected) => assert_eq!(
                    tool.spec().capabilities, expected,
                    "{name} capability drift vs tool_capabilities table"
                ),
                None => {}
            }
            // 描述预算（见 KNOWN_OVER_BUDGET 注释）。
            let length = tool.spec().description.chars().count();
            if KNOWN_OVER_BUDGET.contains(&name.as_str()) {
                assert!(
                    length > 280,
                    "{name} no longer exceeds the legacy 280-char budget ({length} chars) — tighten this guard to <= 280"
                );
            } else {
                assert!(length <= 280, "{name} description {length} chars > 280");
            }
        }
        // 本地常量与迁移表 READ_ONLY/MUTATING 档逐项同型。
        assert_eq!(
            WORKTREE_READ,
            ToolCapabilities {
                concurrency: Concurrency::Parallel,
                streaming: false,
                cancel_grace: Duration::from_secs(1),
                idempotent: true,
                workspace_bound: true,
                interactive: false,
                image_output: false,
            }
        );
        assert_eq!(
            WORKTREE_MUTATING,
            ToolCapabilities {
                concurrency: Concurrency::Serial,
                streaming: false,
                cancel_grace: Duration::from_secs(1),
                idempotent: false,
                workspace_bound: true,
                interactive: false,
                image_output: false,
            }
        );
        // routing_hint 逐字沿用 prompt.rs Layer 2 路由表（L91-95）。
        let hints: Vec<&str> = tools
            .iter()
            .map(|tool| tool.spec().routing_hint.as_deref().expect("hint present"))
            .collect();
        assert_eq!(
            hints,
            vec![
                "worktree_list: List git worktrees before create/bind/remove.",
                "worktree_create: Create a linked worktree with a new branch for risky or parallel work.",
                "worktree_bind: Bind this session to a worktree; file ops run there from the next turn.",
                "worktree_unbind: Release this session's worktree binding.",
                "worktree_remove: Delete a managed worktree.",
            ]
        );
    }

    #[test]
    fn strict_args_decode_fails_closed_before_run() {
        let host: Arc<dyn GitxHost> = Arc::new(RepoHost(PathBuf::from("/tmp/unused")));
        let tool = &v2_tools(host)[1]; // worktree_create
        let failure = match tool.run(
            ctx(std::env::temp_dir().as_path()),
            &serde_json::json!({ "unexpected": true }),
        ) {
            Err(failure) => failure,
            Ok(_) => panic!("unknown field must fail decode"),
        };
        assert_eq!(failure.stage, ErrorStage::ArgsDecode);
        assert!(matches!(failure.detail, ErrorDetail::FieldViolation { .. }));
    }

    #[test]
    fn resources_are_none_for_all_five_worktree_tools() {
        let host: Arc<dyn GitxHost> = Arc::new(RepoHost(PathBuf::from("/tmp/unused")));
        let tools = v2_tools(host);
        let raws = [
            serde_json::json!({}),                                                  // worktree_list
            serde_json::json!({ "branch_name": "feature/x" }),                      // worktree_create
            serde_json::json!({ "worktree_id": "w1" }),                             // worktree_bind
            serde_json::json!({}),                                                  // worktree_unbind
            serde_json::json!({ "worktree_id": "w1", "force": false }),             // worktree_remove
        ];
        for (tool, raw) in tools.iter().zip(raws) {
            let name = tool.spec().name.as_str().to_owned();
            // 断言 None 本身即证明 raw 可解码：解码失败的 raw 会被擦除层
            // 回落成 Opaque(ProgrammaticSubcalls) 而非 None。
            assert_eq!(
                tool.resources(&raw),
                ResourceScope::None,
                "{name} declares no path resources"
            );
        }
    }

    #[tokio::test]
    async fn worktree_list_happy_path_maps_to_worktree_op() {
        let repo = init_repo();
        let host: Arc<dyn GitxHost> = Arc::new(RepoHost(repo.path().to_path_buf()));
        let tool = &v2_tools(host)[0]; // worktree_list
        let artifact = tool
            .run(ctx(repo.path()), &serde_json::json!({}))
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::WorktreeOp {
            op,
            worktree_id,
            branch,
            summary,
        } = artifact
        else {
            panic!("worktree_list must produce WorktreeOp");
        };
        assert_eq!(op, WorktreeOpKind::Listed);
        assert_eq!(worktree_id, None);
        assert_eq!(branch, None);
        assert_eq!(summary, "0 managed worktrees, 0 unmanaged");
    }

    #[tokio::test]
    async fn create_bind_unbind_remove_round_trip_produces_worktree_ops() {
        let repo = init_repo();
        let host: Arc<dyn GitxHost> = Arc::new(RepoHost(repo.path().to_path_buf()));
        let tools = v2_tools(host);
        let context = ctx(repo.path());

        // create（attach=false）→ Created，id/branch 来自输出本体。
        let created = tools[1]
            .run(
                Arc::clone(&context),
                &serde_json::json!({ "branch_name": "feature/rt" }),
            )
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::WorktreeOp {
            op,
            worktree_id,
            branch,
            summary,
        } = created
        else {
            panic!("worktree_create must produce WorktreeOp");
        };
        assert_eq!(op, WorktreeOpKind::Created);
        let worktree_id = worktree_id.expect("create carries the worktree id");
        assert_eq!(branch.as_deref(), Some("feature/rt"));
        assert!(summary.contains("feature/rt → "));

        // bind → Bound，id 自强类型 args 捕获（binding 视图不含 id）。
        let bound = tools[2]
            .run(
                Arc::clone(&context),
                &serde_json::json!({ "worktree_id": worktree_id.clone() }),
            )
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::WorktreeOp {
            op,
            worktree_id: bound_id,
            branch,
            summary,
        } = bound
        else {
            panic!("worktree_bind must produce WorktreeOp");
        };
        assert_eq!(op, WorktreeOpKind::Bound);
        assert_eq!(bound_id.as_deref(), Some(worktree_id.as_str()));
        assert_eq!(branch.as_deref(), Some("feature/rt"));
        assert!(summary.contains("feature/rt @ "));

        // unbind → Unbound（幂等摘要沿用 v1 display）。
        let unbound = tools[3]
            .run(Arc::clone(&context), &serde_json::json!({}))
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::WorktreeOp { op, summary, .. } = unbound else {
            panic!("worktree_unbind must produce WorktreeOp");
        };
        assert_eq!(op, WorktreeOpKind::Unbound);
        assert_eq!(summary, "binding released");

        // remove（owner 会话发起，worktree 干净无需 force）→ Removed。
        let removed = tools[4]
            .run(
                Arc::clone(&context),
                &serde_json::json!({ "worktree_id": worktree_id.clone() }),
            )
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::WorktreeOp {
            op,
            worktree_id: removed_id,
            branch,
            summary,
        } = removed
        else {
            panic!("worktree_remove must produce WorktreeOp");
        };
        assert_eq!(op, WorktreeOpKind::Removed);
        assert_eq!(removed_id.as_deref(), Some(worktree_id.as_str()));
        assert_eq!(branch, None);
        assert_eq!(summary, "worktree removed");
    }

    #[tokio::test]
    async fn workspace_unbound_bridges_to_execution_failure() {
        let host: Arc<dyn GitxHost> = Arc::new(EmptyHost);
        let tool = &v2_tools(host)[0]; // worktree_list
        let failure = tool
            .run(ctx(std::env::temp_dir().as_path()), &serde_json::json!({}))
            .expect("decode ok")
            .await
            .expect_err("unbound workspace must fail");
        // v1 报 Unavailable（workspace_unbound）→ 桥映射 stage=Execution、
        // code=io_fault（"workspace_unbound" 无桥关键词命中）。
        assert_eq!(failure.stage, ErrorStage::Execution);
        assert_eq!(failure.code.as_str(), "io_fault");
        assert!(matches!(failure.detail, ErrorDetail::IoFault { .. }));
    }
}
