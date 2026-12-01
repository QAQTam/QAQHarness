
use std::sync::Arc;
use std::time::Duration;

use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ContentRef2, ErasedAsyncTool, OpaqueBoundary, ResourceScope,
    ToolArtifact, ToolDomain, ToolFailure, ToolSpec,
};
use qaqh_tool_core::{ToolCallContext, ToolExecutionError, ToolRisk};

use crate::process::exec_session::{
    ExecCommandArgs, ExecCommandTool, ExecSessionToolOutput, WriteStdinArgs, WriteStdinTool,
};

const EXEC: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Exclusive,
    streaming: true,
    cancel_grace: Duration::from_secs(5),
    idempotent: false,
    workspace_bound: true,
    interactive: false,
    image_output: false,
};

const EXEC_MODEL_BUDGET: OutputBudget = OutputBudget {
    model_chars: Some(6_000),
    exec_max_output_chars: None,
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
        output_budget: EXEC_MODEL_BUDGET,
        default_timeout,
    }
}

fn to_failure(error: ToolExecutionError) -> ToolFailure {
    error.to_v2_failure()
}

fn exec_session_artifact(output: &ExecSessionToolOutput) -> ToolArtifact {
    let text = if output.output_truncated
        && output.omitted_bytes > 0
        && !output.output.starts_with("[exec 模型面")
    {
        if output.output.is_empty() {
            format!("[truncated: {} bytes omitted]", output.omitted_bytes)
        } else {
            format!(
                "[truncated: {} bytes omitted earlier]\n{}",
                output.omitted_bytes, output.output
            )
        }
    } else {
        output.output.clone()
    };
    ToolArtifact::ExecOutput {
        exit_code: output.exit_code,
        output: ContentRef2::Inline { text },
        exec_session_id: output.exec_session_id.clone(),
        yielded: output.outcome == "yielded",
    }
}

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

        ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
            workdir: args.workdir.clone().unwrap_or_else(|| ".".to_string()),
        })
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            ExecCommandTool.execute(&ctx, args).map_err(to_failure).and_then(|output| {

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

        ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
            workdir: ".".to_string(),
        })
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            WriteStdinTool.execute(&ctx, args).map_err(to_failure).and_then(|output| {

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

    const VALID_SESSION_ID: &str = "execs_01M8GK93YHA6EN4QKRN4H0V01G";

    fn ctx(root: &std::path::Path) -> Arc<ToolCallContext> {
        Arc::new(ToolCallContext {
            call_id: "c1".to_owned(),
            session_id: "s1".to_owned(),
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

            assert_eq!(tool.spec().capabilities, EXEC, "{name} capability drift");
            assert_eq!(tool.spec().output_budget, EXEC_MODEL_BUDGET, "{name} output budget drift");
        }

        assert_eq!(
            tools[0].spec().routing_hint.as_deref(),
            Some("exec_command: Run a shell command; long-running ones return an exec session id.")
        );
        assert_eq!(
            tools[1].spec().routing_hint.as_deref(),
            Some("write_stdin: Read new output from or send input to an execution session.")
        );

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

        assert_eq!(
            tool.resources(&serde_json::json!({ "cmd": "ls", "workdir": "sub/dir" })),
            ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
                workdir: "sub/dir".to_owned(),
            })
        );

        assert_eq!(
            tool.resources(&serde_json::json!({ "cmd": "ls" })),
            ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
                workdir: ".".to_owned(),
            })
        );

        let stdin = ErasedAsyncTool::erase(WriteStdinTool);
        assert_eq!(
            stdin.resources(&serde_json::json!({ "exec_session_id": VALID_SESSION_ID })),
            ResourceScope::Opaque(OpaqueBoundary::WorkspaceExec {
                workdir: ".".to_owned(),
            })
        );

        assert_eq!(
            stdin.resources(&serde_json::json!({ "nope": 1 })),
            ResourceScope::Opaque(OpaqueBoundary::ProgrammaticSubcalls)
        );
    }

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

    #[derive(Debug)]
    struct OomFactHost;

    fn oom_host_result() -> qaqh_tool_core::tool_api::ExecCommandResult {
        qaqh_tool_core::tool_api::ExecCommandResult {
            outcome: qaqh_tool_core::ToolCallOutcome::Completed,
            exec_session_id: Some(qaqh_tool_core::ExecSessionId::new(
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
