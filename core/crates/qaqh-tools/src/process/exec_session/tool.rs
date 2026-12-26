use qaqh_tool_core::tool_api::{
    ExecCommandRequest, ExecCommandResult, ToolCallContext, ToolError, ToolErrorKind,
    ToolExecutionError, WriteStdinRequest,
};
use qaqh_tool_core::{ExecSessionId, ToolCallOutcome};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecCommandArgs {
    /// Command string.
    pub cmd: String,
    /// Working directory.
    #[serde(default)]
    pub workdir: Option<String>,
    /// Hard timeout in ms.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Reason to run outside sandbox (requires approval).
    #[serde(default)]
    pub escalate_reason: Option<String>,
}

const DEFAULT_EXEC_YIELD_MS: u32 = 10_000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteStdinArgs {
    /// Exec session id.
    pub exec_session_id: String,
    /// Input keystrokes, or empty to poll.
    #[serde(default)]
    pub chars: String,
    /// Wait ms (5000..=300000 poll; 250..=30000 send).
    #[serde(default)]
    pub yield_time_ms: Option<u32>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExecSessionToolOutput {
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exec_session_id: Option<String>,
    pub output: String,
    pub output_truncated: bool,
    pub omitted_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_bytes_written: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// D1-2 层 3：资源护栏 OOM 事实（命中时 v2 出口转纯净 ToolFailure）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_oom: Option<qaqh_tool_core::tool_api::ResourceOomFact>,
    #[serde(skip)]
    #[schemars(skip)]
    pub log_path: Option<String>,
}

impl From<ExecCommandResult> for ExecSessionToolOutput {
    fn from(result: ExecCommandResult) -> Self {
        let (outcome, error_code, error_message) = match &result.outcome {
            ToolCallOutcome::Completed => ("completed", None, None),
            ToolCallOutcome::Yielded { .. } => ("yielded", None, None),
            ToolCallOutcome::Failed { error } => (
                "failed",
                Some(error.code.clone()),
                Some(error.message.clone()),
            ),
            ToolCallOutcome::Cancelled { reason } => (
                "cancelled",
                Some("cancelled".into()),
                Some(format!("execution call cancelled: {reason:?}")),
            ),
            ToolCallOutcome::Interrupted { reason } => (
                "interrupted",
                Some("interrupted".into()),
                Some(format!("execution call interrupted: {reason:?}")),
            ),
        };
        Self {
            outcome: outcome.into(),
            exec_session_id: result.exec_session_id.map(|id| id.to_string()),
            output: result.output,
            output_truncated: result.output_truncated,
            omitted_bytes: result.omitted_bytes,
            exit_code: result.exit_code,
            timed_out: result.timed_out,
            cancelled: result.cancelled,
            input_bytes_written: result.input_bytes_written,
            error_code,
            error_message,
            resource_oom: result.resource_oom,
            log_path: result.log_path,
        }
    }
}

pub struct ExecCommandTool;

impl ExecCommandTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        context: &ToolCallContext,
        args: ExecCommandArgs,
    ) -> Result<ExecSessionToolOutput, ToolExecutionError> {
        if args.cmd.trim().is_empty() {
            return Err(ToolError::invalid_arguments("cmd must not be empty").into());
        }
        let yield_time_ms = DEFAULT_EXEC_YIELD_MS;
        let max_output_chars = output_budget(context.exec_max_output_chars)?;
        let shell = crate::process::exec::handler::resolve_shell(context, None, None)?;
        crate::process::exec::handler::ensure_shell_available(shell)?;

        let command = crate::process::exec::handler::normalize_command_rg(&args.cmd);
        let argv = shell.derive_exec_args_with(&command, None);
        let cwd = args
            .workdir
            .as_deref()
            .map(|workdir| crate::process::file_mutate::resolve_mutation_path(context, workdir))
            .or_else(|| {
                let workspace = context.workspace_root.to_string_lossy();
                (!workspace.is_empty() && workspace != ".").then(|| workspace.into_owned())
            });
        let escalated = args
            .escalate_reason
            .as_deref()
            .is_some_and(|reason| !reason.trim().is_empty());
        let effective_sandbox = if escalated {
            qaqh_config_schema::policy::SandboxSpec::disabled()
        } else {
            context.sandbox_spec().clone()
        };
        // ADR-0080: on Windows an enabled sandbox spec is served by the MXC
        // piped session in the manager; it has no PTY launch plan. The legacy
        // `prepare_pty_launch` is only consulted for disabled/escalated or
        // non-Windows sessions and its error is returned as-is (no auto-retry).
        let windows_mxc_pipes = cfg!(windows) && effective_sandbox.enabled;
        let mut child_env = crate::process::exec::direct::minimal_child_env();
        if !windows_mxc_pipes && !child_env.iter().any(|(key, _)| key == "TERM") {
            child_env.push(("TERM".into(), "xterm-256color".into()));
        }
        child_env.extend(crate::process::exec::env_overlay::snapshot());
        child_env.extend(crate::process::exec::direct::forced_child_env());

        let mut payload_path = None;
        let (host_argv, env) = if windows_mxc_pipes {
            (argv.clone(), child_env)
        } else {
            let launch = qaqh_sandbox::prepare_pty_launch(
                &argv,
                cwd.as_deref(),
                &child_env,
                &effective_sandbox,
            )
            .map_err(|message| {
                ToolExecutionError::from(ToolError::new(ToolErrorKind::Execution, message))
            })?;
            payload_path = launch.payload_path;
            (launch.argv, launch.wrapper_env.unwrap_or(child_env))
        };
        let host = context.exec_host.as_ref().ok_or_else(|| {
            ToolExecutionError::from(ToolError::new(
                ToolErrorKind::Unavailable,
                "execution session host was not injected for this conversation",
            ))
        })?;
        let result = host.exec_command(
            context,
            ExecCommandRequest {
                command: args.cmd,
                argv: host_argv,
                cwd,
                env,
                tty: true,
                yield_time_ms,
                timeout_ms: args.timeout_ms,
                max_output_chars,
                sandbox_spec: Some(effective_sandbox),
            },
        );
        if result.is_err() {
            if let Some(path) = payload_path {
                let _ = std::fs::remove_file(path);
            }
        }
        let result = result?;
        Ok(result.into())
    }
}

pub struct WriteStdinTool;

impl WriteStdinTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        context: &ToolCallContext,
        args: WriteStdinArgs,
    ) -> Result<ExecSessionToolOutput, ToolExecutionError> {
        if !ExecSessionId::is_valid(&args.exec_session_id) {
            return Err(
                ToolError::invalid_arguments("exec_session_id must be an execs_ ULID").into(),
            );
        }
        if args.chars.len() > 64 * 1024 {
            return Err(
                ToolError::invalid_arguments("chars exceeds the 64 KiB UTF-8 input limit").into(),
            );
        }
        let default_yield = if args.chars.is_empty() { 5_000 } else { 250 };
        let yield_time_ms = args.yield_time_ms.unwrap_or(default_yield);

        let (min_yield, max_yield) = if args.chars.is_empty() {
            (5_000, 300_000)
        } else {
            (250, 30_000)
        };
        if !(min_yield..=max_yield).contains(&yield_time_ms) {
            return Err(ToolError::invalid_arguments(format!(
                "yield_time_ms must be between {min_yield} and {max_yield} for this input"
            ))
            .into());
        }
        let max_output_chars = output_budget(context.exec_max_output_chars)?;
        let host = context.exec_host.as_ref().ok_or_else(|| {
            ToolExecutionError::from(ToolError::new(
                ToolErrorKind::Unavailable,
                "execution session host was not injected for this conversation",
            ))
        })?;
        let result = host.write_stdin(
            context,
            WriteStdinRequest {
                exec_session_id: ExecSessionId::new(args.exec_session_id),
                chars: args.chars,
                yield_time_ms,
                max_output_chars,
            },
        )?;
        Ok(result.into())
    }
}

fn output_budget(policy_default: Option<u32>) -> Result<u32, ToolExecutionError> {
    let budget = policy_default.unwrap_or(32_000);
    if !(1..=200_000).contains(&budget) {
        return Err(
            ToolError::invalid_arguments("max_output_chars must be between 1 and 200000").into(),
        );
    }
    Ok(budget)
}
