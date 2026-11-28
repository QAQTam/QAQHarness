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
    Concurrency, OutputBudget, ToolCapabilities, ToolName,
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
// 迁移表只覆盖 20 个核心词表工具，worktree 五件不在其中（v1 旧表对它们
// 无条目）：本地常量按表内 READ_ONLY / MUTATING 档同型声明即 spec 侧真值，
// P4-4 删表后成为唯一事实源。守卫测试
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

/// v2 失败桥：inherent `execute` 的 v1 错误 → 冻结 [`ToolFailure`]。
fn to_failure(error: ToolExecutionError) -> ToolFailure {
    error.to_v2_failure()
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
        let tool = WorktreeListTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(|output| {
                let mut summary = format!(
                    "{} managed worktrees, {} unmanaged",
                    output.result.worktrees.len(),
                    output.result.unmanaged_paths.len()
                );
                for wt in &output.result.worktrees {
                    let owner = wt.owner_session_id.as_deref().unwrap_or("free");
                    let missing = if wt.missing_dir { " [missing_dir]" } else { "" };
                    summary.push_str(&format!(
                        "\n- id={} branch={} path={} owner={}{missing}",
                        wt.id, wt.branch, wt.path, owner
                    ));
                }
                for path in &output.result.unmanaged_paths {
                    summary.push_str(&format!("\n- unmanaged: {path}"));
                }
                ToolArtifact::WorktreeOp {
                    op: WorktreeOpKind::Listed,
                    worktree_id: None,
                    branch: None,
                    summary,
                }
            })
        })
    }
}

// ── worktree_create ─────────────────────────────────────────────────────

impl AsyncTool for WorktreeCreateTool {
    type Args = WorktreeCreateArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "worktree_create",
            ToolDomain::Worktree,
            "Create a git worktree: new branch branch_name checked out from base_ref (default HEAD) into .qaqh/worktree. Prefer worktrees for parallel or risky work. attach=true binds this session on next turn; attach=false creates only.",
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
        let tool = WorktreeCreateTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(|output| ToolArtifact::WorktreeOp {
                op: WorktreeOpKind::Created,
                worktree_id: Some(output.result.worktree.id.clone()),
                branch: Some(output.result.worktree.branch.clone()),
                summary: format!(
                    "{} → {}",
                    output.result.worktree.branch, output.result.worktree.path
                ),
            })
        })
    }
}

// ── worktree_bind ───────────────────────────────────────────────────────

impl AsyncTool for WorktreeBindTool {
    type Args = WorktreeBindArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "worktree_bind",
            ToolDomain::Worktree,
            "Bind this session to a managed worktree (id from worktree_list). From the next turn, file ops and exec run in the worktree while .qaqh artifacts stay in the source workspace. One binding per session; call worktree_unbind first to switch.",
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
        let tool = WorktreeBindTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            let worktree_id = args.worktree_id.clone();
            tool.execute(&ctx, args).map_err(to_failure).map(move |output| ToolArtifact::WorktreeOp {
                op: WorktreeOpKind::Bound,
                worktree_id: Some(worktree_id),
                branch: Some(output.binding.branch.clone()),
                summary: format!(
                    "{} @ {}",
                    output.binding.branch, output.binding.worktree_root
                ),
            })
        })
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
        let tool = WorktreeUnbindTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(|output| ToolArtifact::WorktreeOp {
                op: WorktreeOpKind::Unbound,
                worktree_id: None,
                branch: None,
                summary: if output.result.unbound {
                    "binding released".to_owned()
                } else {
                    "session had no worktree binding".to_owned()
                },
            })
        })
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
        let tool = WorktreeRemoveTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            let worktree_id = args.worktree_id.clone();
            tool.execute(&ctx, args).map_err(to_failure).map(move |_| ToolArtifact::WorktreeOp {
                op: WorktreeOpKind::Removed,
                worktree_id: Some(worktree_id),
                branch: None,
                summary: "worktree removed".to_owned(),
            })
        })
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
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: ToolCallSource::Model,
        })
    }

    /// 描述预算：全部 5 件严格 ≤ 280 字符红线（P4-0 注册闸）。
    #[test]
    fn all_five_specs_declare_routing_and_capability_guard() {
        let host: Arc<dyn GitxHost> = Arc::new(RepoHost(PathBuf::from("/tmp/unused")));
        let tools = v2_tools(Arc::clone(&host));
        assert_eq!(tools.len(), 5);
        for tool in &tools {
            let name = tool.spec().name.as_str().to_owned();
            assert!(tool.spec().routing_hint.is_some(), "{name} needs a hint");
            assert_eq!(tool.spec().domain, ToolDomain::Worktree);
            let length = tool.spec().description.chars().count();
            assert!(length <= 280, "{name} description {length} chars > 280");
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

        // list 必须把新建 worktree 的 id/branch/path 放进 summary，模型才能拿 id bind/remove。
        let listed = tools[0]
            .run(Arc::clone(&context), &serde_json::json!({}))
            .expect("decode ok")
            .await
            .expect("run ok");
        let ToolArtifact::WorktreeOp {
            op: list_op,
            summary: list_summary,
            ..
        } = listed
        else {
            panic!("worktree_list must produce WorktreeOp");
        };
        assert_eq!(list_op, WorktreeOpKind::Listed);
        assert!(list_summary.contains(&worktree_id), "summary missing id: {list_summary}");
        assert!(list_summary.contains("feature/rt"), "summary missing branch: {list_summary}");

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
