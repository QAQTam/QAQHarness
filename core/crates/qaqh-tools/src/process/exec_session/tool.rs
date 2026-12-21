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
    /// Wrapper shell (pwsh | bash | bash4windows | zsh | sh).
    #[serde(default)]
    pub shell: Option<ShellName>,
    /// Login shell.
    #[serde(default)]
    pub login: bool,
    /// Allocate PTY (default true).
    #[serde(default = "default_tty")]
    pub tty: bool,
    /// Wait ms (250..=30000).
    #[serde(default)]
    pub yield_time_ms: Option<u32>,
    /// Hard deadline ms.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Max output chars.
    #[serde(default)]
    pub max_output_chars: Option<u32>,
    /// Bypass sandbox with approval.
    #[serde(default)]
    pub with_escalated_permissions: Option<bool>,
    /// Approval reason if escalated.
    #[serde(default)]
    pub justification: Option<String>,
}

/// exec_command `shell` 字段的白名单——这个 enum **就是**模型面 schema：
/// `powershell`（Windows PowerShell 5.1，无 `&&` 语句分隔符）与 `cmd` 只保留
/// 给 config `exec.default_shell` 与 bare-machine 兜底降级链，不再出现在
/// 模型面。任何 payload 解释器（node/bun/python）是 `cmd` 里运行的程序，
/// 不是包装 shell（历史上模型把 shell 字段当「payload 解释器选择器」填
/// node/python → unknown_shell）。
///
/// 变体说明使用 `//` 而非 `///`：schemars 1.x 会把带 doc comment 的 unit enum
/// 展开成 `oneOf`（为每项塞 `description`），触发模型面禁用聚合键守卫。
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ShellName {

    Bash,

    #[serde(rename = "bash4windows")]
    Bash4Windows,

    Zsh,

    Sh,

    Pwsh,
}

impl ShellName {

    pub(crate) fn config_name(&self) -> &'static str {
        match self {
            ShellName::Bash | ShellName::Bash4Windows => "bash",
            ShellName::Zsh => "zsh",
            ShellName::Sh => "sh",
            ShellName::Pwsh => "pwsh",
        }
    }
}

fn default_tty() -> bool {
    true
}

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
    /// Max output chars.
    #[serde(default)]
    pub max_output_chars: Option<u32>,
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
        let yield_time_ms = args.yield_time_ms.unwrap_or(10_000);
        if !(250..=30_000).contains(&yield_time_ms) {
            return Err(ToolError::invalid_arguments(
                "yield_time_ms must be between 250 and 30000",
            )
            .into());
        }
        let max_output_chars = output_budget(context.exec_max_output_chars, args.max_output_chars)?;
        let shell = crate::process::exec::handler::resolve_shell(
            context,
            args.shell.as_ref().map(|shell| shell.config_name()),
            None,
        )?;
        crate::process::exec::handler::ensure_shell_available(shell)?;
        if args.login
            && !matches!(
                shell,
                crate::process::exec::shell::Shell::Bash
                    | crate::process::exec::shell::Shell::Zsh
                    | crate::process::exec::shell::Shell::Sh
            )
        {
            return Err(ToolError::invalid_arguments(
                "login=true is supported only with bash, zsh, or sh",
            )
            .into());
        }

        let command = crate::process::exec::handler::normalize_command_rg(&args.cmd);
        let mut argv = shell.derive_exec_args_with(&command, None);
        if args.login {
            argv[1] = "-lc".into();
        }
        let cwd = args
            .workdir
            .as_deref()
            .map(|workdir| crate::process::file_mutate::resolve_mutation_path(context, workdir))
            .or_else(|| {
                let workspace = context.workspace_root.to_string_lossy();
                (!workspace.is_empty() && workspace != ".").then(|| workspace.into_owned())
            });
        let _ = &args.justification;
        let effective_sandbox = if args.with_escalated_permissions.unwrap_or(false) {
            qaqh_config::policy::SandboxSpec::disabled()
        } else {
            context.sandbox_spec().clone()
        };
        // ADR-0080: on Windows an enabled sandbox spec is served by the MXC
        // piped session in the manager; it has no PTY launch plan. The legacy
        // `prepare_pty_launch` is only consulted for disabled/escalated or
        // non-Windows sessions and its error is returned as-is (no auto-retry).
        let windows_mxc_pipes = cfg!(windows) && effective_sandbox.enabled;
        let mut payload_path = None;
        let host_argv = if windows_mxc_pipes {
            argv.clone()
        } else {
            let launch =
                qaqh_sandbox::prepare_pty_launch(&argv, cwd.as_deref(), &effective_sandbox)
                    .map_err(|message| {
                        ToolExecutionError::from(ToolError::new(ToolErrorKind::Execution, message))
                    })?;
            payload_path = launch.payload_path;
            launch.argv
        };
        let mut env = crate::process::exec::direct::minimal_child_env();
        if args.tty && !windows_mxc_pipes && !env.iter().any(|(key, _)| key == "TERM") {
            env.push(("TERM".into(), "xterm-256color".into()));
        }

        env.extend(crate::process::exec::env_overlay::snapshot());

        env.extend(crate::process::exec::direct::forced_child_env());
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
                tty: args.tty,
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
        let max_output_chars = output_budget(context.exec_max_output_chars, args.max_output_chars)?;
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

fn output_budget(
    policy_default: Option<u32>,
    requested: Option<u32>,
) -> Result<u32, ToolExecutionError> {

    let budget = requested.unwrap_or(policy_default.unwrap_or(32_000));
    if !(1..=200_000).contains(&budget) {
        return Err(
            ToolError::invalid_arguments("max_output_chars must be between 1 and 200000").into(),
        );
    }
    Ok(budget)
}
