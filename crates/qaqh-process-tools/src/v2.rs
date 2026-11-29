//! v4.9 P4-3：进程工具面的 `AsyncTool` v2 迁移（ADR-0049 §决策四）。
//!
//! 与 qaqh-file-tools/src/v2.rs 同款先例：每个工具在同一 struct 上实现
//! [`AsyncTool`]——`spec()` 单源自声明元数据（描述/类别/风险/超时沿用
//! 原工具 meta 电报体，`routing_hint` 逐字沿用 prompt.rs Layer 2 路由表）、
//! `resources()` 从强类型参数声明 `Opaque(WorkspaceExec)` 边界（进程副作用
//! 注定静态解析不完备，调度期强制独占）、`run()` 复用 inherent `execute`
//! 业务逻辑并把输出收敛为封闭 [`ToolArtifact::ExecOutput`]（失败经
//! `to_v2_failure` 桥映射）。执行体是同步函数，`Box::pin(std::future::ready(...))`
//! 收口，零 `block_in_place`。
//!
//! P4-4 起，本文件是进程工具的唯一实现面；v1 trait 已处决。

use std::sync::Arc;
use std::time::Duration;

use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ContentRef2, ErasedAsyncTool, OpaqueBoundary, ResourceScope,
    ToolArtifact, ToolDomain, ToolFailure, ToolSpec,
};
use qaqh_tool_core::{ToolCallContext, ToolExecutionError, ToolRisk};

use crate::exec_session::{
    ExecCommandArgs, ExecCommandTool, ExecSessionToolOutput, WriteStdinArgs, WriteStdinTool,
};

// ── 能力常量（与 tool_capabilities 迁移表 EXEC 档逐项一致；守卫测试防漂移）──

/// 执行会话工具：独占批次，poll 和输入共享每会话交互锁（迁移表 `EXEC` 档）。
const EXEC: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Exclusive,
    streaming: true,
    cancel_grace: Duration::from_secs(5),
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

/// v2 失败桥：inherent 执行的 [`ToolExecutionError`] → 冻结 [`ToolFailure`]。
fn to_failure(error: ToolExecutionError) -> ToolFailure {
    error.to_v2_failure()
}

/// `ExecSessionToolOutput` → 封闭 [`ToolArtifact::ExecOutput`]。
/// 字段取自 v1 输出实际字段（exit_code/output/exec_session_id/outcome）；
/// 读不到的字段诚实 `None`。
fn exec_session_artifact(output: &ExecSessionToolOutput) -> ToolArtifact {
    ToolArtifact::ExecOutput {
        exit_code: output.exit_code,
        output: ContentRef2::Inline {
            text: output.output.clone(),
        },
        exec_session_id: output.exec_session_id.clone(),
        yielded: output.outcome == "yielded",
    }
}

// ── exec_command ────────────────────────────────────────────────────────

impl AsyncTool for ExecCommandTool {
    type Args = ExecCommandArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "exec_command",
            ToolDomain::Process,
            "Run a shell command (sandboxed by default); `cmd` is wrapped by the selected shell dialect (`shell`). Long-running commands return an exec session id — read output or send input via `write_stdin`. Payload interpreters (node/bun/python/deno) run inside `cmd`, never as `shell`.",
            "exec_command: Run a shell command; long-running ones return an exec session id.",
            ToolCategory::Exec,
            ToolRisk::Destructive,
            EXEC,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, args: &Self::Args) -> ResourceScope {
        // 进程副作用（变量展开/管道/子脚本）注定静态解析不完备：从强类型参数
        // 取 workdir（禁止按名猜 JSON），声明 Opaque(WorkspaceExec) 强制独占。
        ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
            workdir: args.workdir.clone().unwrap_or_else(|| ".".to_string()),
        })
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            ExecCommandTool.execute(&ctx, args).map_err(to_failure).and_then(|output| {
                // D1-2 层 3：资源护栏 OOM 命中 → 直接返回纯净结构化失败卡
                // （5 字段 ToolFailureView 经 project_v3_failure 抵达前端与
                // 模型面；不拼接退出前输出或遥测行——产品取舍冻结 2026-11-29）。
                if let Some(fact) = output.resource_oom.as_ref() {
                    return Err(qaqh_tool_core::v2::ToolFailure::resource_oom(
                        &fact.scope,
                        fact.peak_rss_bytes,
                        &fact.recovery_hint,
                    ));
                }
                Ok(exec_session_artifact(&output))
            })
        })
    }
}

// ── write_stdin ─────────────────────────────────────────────────────────

impl AsyncTool for WriteStdinTool {
    type Args = WriteStdinArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "write_stdin",
            ToolDomain::Process,
            "Read new output from an execution session, send terminal input, or interrupt with exactly Ctrl-C. Empty `chars` polls (yield_time_ms 5000..=300000 — one large poll waits for exit); non-empty `chars` sends keystrokes (yield_time_ms 250..=30000).",
            "write_stdin: Read new output from or send input to an execution session.",
            ToolCategory::Exec,
            ToolRisk::Destructive,
            EXEC,
            Duration::from_secs(310),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        // 参数面无 workdir 字段（目标由 exec_session_id 寻址）：按缺省工作区
        // 执行边界声明，与 exec_command 同档独占调度。
        ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
            workdir: ".".to_string(),
        })
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            WriteStdinTool.execute(&ctx, args).map_err(to_failure).and_then(|output| {
                // D1-2 层 3：write_stdin 轮询路径同律（护栏归因必须覆盖
                // `!starting_call` 的轮询出口）。
                if let Some(fact) = output.resource_oom.as_ref() {
                    return Err(qaqh_tool_core::v2::ToolFailure::resource_oom(
                        &fact.scope,
                        fact.peak_rss_bytes,
                        &fact.recovery_hint,
                    ));
                }
                Ok(exec_session_artifact(&output))
            })
        })
    }
}

// ── 装配入口 ────────────────────────────────────────────────────────────

/// 进程工具 v2 全量面（exec_command + write_stdin）。执行会话宿主经
/// `ToolCallContext.exec_host` 按调用注入——v1 `register` 无构造参数，
/// 装配函数同样无参。
pub fn v2_tools() -> Vec<ErasedAsyncTool> {
    vec![
        ErasedAsyncTool::erase(ExecCommandTool),
        ErasedAsyncTool::erase(WriteStdinTool),
    ]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use qaqh_tool_core::permission::PermissionLevel;
    use qaqh_tool_core::tool_api::{CancellationToken, SandboxMode, SandboxSpec, ToolCallSource};
    use qaqh_tool_core::v2::{ErrorDetail, ErrorStage};

    /// 合法 exec_session_id（Crockford base32，26 字符）。
    const VALID_SESSION_ID: &str = "execs_01M8GK93YHA6EN4QKRN4H0V01G";

    fn ctx(root: &std::path::Path) -> Arc<ToolCallContext> {
        Arc::new(ToolCallContext {
            call_id: "c1".to_owned(),
            session_id: "s1".to_owned(),
            workspace_root: root.to_path_buf(),
            permission_level: PermissionLevel::WorkspaceWrite,
            sandbox: SandboxMode::Main,
            // disabled：让 e2e 穿过 prepare_pty_launch 直达 exec_host 缺失分支。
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

    #[test]
    fn specs_declare_routing_and_capability_table() {
        let tools = v2_tools();
        assert_eq!(tools.len(), 2);
        for (tool, timeout) in [
            (&tools[0], Duration::from_secs(30)),
            (&tools[1], Duration::from_secs(310)),
        ] {
            let name = tool.spec().name.as_str().to_owned();
            assert!(matches!(name.as_str(), "exec_command" | "write_stdin"));
            assert_eq!(tool.spec().category, ToolCategory::Exec);
            assert_eq!(tool.spec().risk, ToolRisk::Destructive);
            assert_eq!(tool.spec().default_timeout, timeout);
            assert!(tool.spec().routing_hint.is_some(), "{name} needs a hint");
            assert_eq!(tool.spec().domain, ToolDomain::Process);
            // 能力档与迁移表 EXEC 档逐项一致（独占批次 + 流式 + workspace 绑定）。
            assert_eq!(tool.spec().capabilities, EXEC, "{name} capability drift");
        }
        // routing_hint 逐字沿用 prompt.rs Layer 2 路由表（L89-90）。
        assert_eq!(
            tools[0].spec().routing_hint.as_deref(),
            Some("exec_command: Run a shell command; long-running ones return an exec session id.")
        );
        assert_eq!(
            tools[1].spec().routing_hint.as_deref(),
            Some("write_stdin: Read new output from or send input to an execution session.")
        );
        // 描述预算 ≤ 280（P4-0 注册闸红线）；超线即打印实测长度。
        for tool in &tools {
            let name = tool.spec().name.as_str();
            let length = tool.spec().description.chars().count();
            assert!(length <= 280, "{name} description {length} chars > 280");
        }
    }

    #[test]
    fn strict_args_decode_fails_closed_before_run() {
        let tool = ErasedAsyncTool::erase(ExecCommandTool);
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
    fn resources_declare_opaque_workspace_exec_from_typed_args() {
        let tool = ErasedAsyncTool::erase(ExecCommandTool);
        // workdir 从强类型参数取。
        assert_eq!(
            tool.resources(&serde_json::json!({ "cmd": "ls", "workdir": "sub/dir" })),
            ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
                workdir: "sub/dir".to_owned(),
            })
        );
        // 缺省 workdir → "."。
        assert_eq!(
            tool.resources(&serde_json::json!({ "cmd": "ls" })),
            ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
                workdir: ".".to_owned(),
            })
        );
        // write_stdin 参数面无 workdir 字段 → "."。
        let stdin = ErasedAsyncTool::erase(WriteStdinTool);
        assert_eq!(
            stdin.resources(&serde_json::json!({ "exec_session_id": VALID_SESSION_ID })),
            ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
                workdir: ".".to_owned(),
            })
        );
        // 解码失败的 raw 由擦除层按最保守档兜底（Opaque 独占）。
        assert_eq!(
            stdin.resources(&serde_json::json!({ "nope": 1 })),
            ResourceScope::Opaque(OpaqueBoundary::ProgrammaticSubcalls)
        );
    }

    // e2e（失败桥）：crate 内无 exec_session 测试 harness（无现成
    // `impl ExecSessionHost` 桩可复用），happy path 如实登记未验；两条
    // 失败端到端经擦除面驱动 v1 全量前置校验后桥映射，验证 stage/code。

    #[tokio::test]
    async fn exec_command_without_host_bridges_to_execution_failure() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ErasedAsyncTool::erase(ExecCommandTool);
        let failure = tool
            .run(
                ctx(dir.path()),
                &serde_json::json!({ "cmd": "echo hi", "tty": false }),
            )
            .expect("decode ok")
            .await
            .expect_err("missing exec host must fail");
        // v1 报 Unavailable（manager 未注入）→ 桥映射 stage=Execution、
        // code=io_fault（"unavailable" 无关键词命中，回落 IoFault）。
        assert_eq!(failure.stage, ErrorStage::Execution);
        assert_eq!(failure.code.as_str(), "io_fault");
        assert!(matches!(failure.detail, ErrorDetail::IoFault { .. }));
    }

    #[tokio::test]
    async fn write_stdin_without_host_bridges_to_execution_failure() {
        let tool = ErasedAsyncTool::erase(WriteStdinTool);
        let failure = tool
            .run(
                ctx(std::env::temp_dir().as_path()),
                &serde_json::json!({ "exec_session_id": VALID_SESSION_ID }),
            )
            .expect("decode ok")
            .await
            .expect_err("missing exec host must fail");
        assert_eq!(failure.stage, ErrorStage::Execution);
        assert_eq!(failure.code.as_str(), "io_fault");
    }

    // ── D1-2 反证 3 分层 A：resource_oom 命中 → 纯净结构化失败卡 ──────────

    /// 返回携带 `resource_oom` 事实的宿主桩（真实现由反证 3 分层 B 经真实
    /// scope 承载；本桩聚焦 v2 出口映射的纯度契约）。
    #[derive(Debug)]
    struct OomFactHost;

    fn oom_host_result() -> qaqh_tool_core::tool_api::ExecCommandResult {
        qaqh_tool_core::tool_api::ExecCommandResult {
            outcome: qaqh_types::ToolCallOutcome::Completed,
            exec_session_id: Some(qaqh_types::ExecSessionId::new(
                VALID_SESSION_ID.to_owned(),
            )),
            output: String::new(),
            output_truncated: false,
            omitted_bytes: 0,
            exit_code: Some(137),
            timed_out: false,
            cancelled: false,
            input_bytes_written: None,
            resource_oom: Some(qaqh_tool_core::tool_api::ResourceOomFact {
                scope: format!("qaqh-exec-{VALID_SESSION_ID}.scope"),
                peak_rss_bytes: Some(192 * 1024 * 1024),
                recovery_hint:
                    "process tree was OOM-killed; retry with cargo -j1 (or reduced -j)"
                        .to_owned(),
            }),
        }
    }

    impl qaqh_tool_core::tool_api::ExecSessionHost for OomFactHost {
        fn exec_command(
            &self,
            _context: &ToolCallContext,
            _request: qaqh_tool_core::tool_api::ExecCommandRequest,
        ) -> Result<qaqh_tool_core::tool_api::ExecCommandResult, qaqh_tool_core::tool_api::ToolError>
        {
            Ok(oom_host_result())
        }

        fn write_stdin(
            &self,
            _context: &ToolCallContext,
            _request: qaqh_tool_core::tool_api::WriteStdinRequest,
        ) -> Result<qaqh_tool_core::tool_api::ExecCommandResult, qaqh_tool_core::tool_api::ToolError>
        {
            Ok(oom_host_result())
        }
    }

    fn ctx_with_host(root: &std::path::Path) -> Arc<ToolCallContext> {
        let mut context = (*ctx(root)).clone();
        context.exec_host = Some(Arc::new(OomFactHost));
        Arc::new(context)
    }

    /// 红证明：拆掉 `run()` 的 `resource_oom` 分支 → 工具会把 OOM 击杀包装
    /// 成成功 `ExecOutput`（exit_code=137 的伪绿卡），本测试必红。
    #[tokio::test]
    async fn exec_command_oom_fact_bridges_to_pure_resource_failure() {
        let dir = tempfile::tempdir().unwrap();
        let failure = ErasedAsyncTool::erase(ExecCommandTool)
            .run(
                ctx_with_host(dir.path()),
                &serde_json::json!({ "cmd": "cargo build", "tty": false }),
            )
            .expect("decode ok")
            .await
            .expect_err("resource_oom hit must yield a failure card");
        assert_eq!(failure.stage, ErrorStage::Resource);
        assert_eq!(failure.code.as_str(), "resource_oom_killed");
        assert!(failure.retryable, "OOM 击杀必须标记可重试");
        assert!(matches!(
            &failure.detail,
            ErrorDetail::ResourceOom { scope, peak_rss_bytes: Some(_) }
                if scope.starts_with("qaqh-exec-")
        ));
        assert_eq!(
            failure.recovery_hint.as_deref(),
            Some("process tree was OOM-killed; retry with cargo -j1 (or reduced -j)")
        );
    }

    /// write_stdin 轮询出口同律：`!starting_call` 的轮询路径命中
    /// `resource_oom` 同样必须返回纯净失败卡（不拼接轮询输出）。
    #[tokio::test]
    async fn write_stdin_oom_fact_bridges_to_pure_resource_failure() {
        let dir = tempfile::tempdir().unwrap();
        let failure = ErasedAsyncTool::erase(WriteStdinTool)
            .run(
                ctx_with_host(dir.path()),
                &serde_json::json!({ "exec_session_id": VALID_SESSION_ID }),
            )
            .expect("decode ok")
            .await
            .expect_err("resource_oom hit must yield a failure card");
        assert_eq!(failure.stage, ErrorStage::Resource);
        assert_eq!(failure.code.as_str(), "resource_oom_killed");
        assert!(failure.retryable);
        assert!(matches!(
            &failure.detail,
            ErrorDetail::ResourceOom { .. }
        ));
    }
}
