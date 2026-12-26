//! Windows sandboxed one-shot execution through MXC `run_blocking` (ADR-0080).
//!
//! Every enabled Windows `SandboxSpec` reaches this module; there is no
//! fallback to a bare `std::process::Command`. Preparation, policy, backend or
//! launch failures are returned as typed non-retryable tool errors and the
//! scratch directory is always cleaned up.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::{Duration, Instant};

use qaqh_config_schema::policy::SandboxSpec;
use qaqh_sandbox::mxc::{MxcError, MxcRunOutcome, MxcRunRequest};

use crate::process::tool_api::ToolExecutionError;
use crate::process::{ExecOutputStream, ExecProgressSender};

use super::direct::ExecOutput;
use super::mxc_output::decode_stream;
use super::mxc_support::{
    MxcEnvLayers, MxcScratch, build_environment, collect_redactions, resolve_cwd, sandbox_argv,
    tool_error,
};
use super::truncate::{char_truncate, strip_ansi};

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_one_shot(
    argv: &[String],
    env: Option<&[(String, String)]>,
    cwd: Option<&str>,
    max_output_chars: u32,
    timeout_secs: u64,
    background_after_secs: Option<u64>,
    cancel: Option<Arc<AtomicBool>>,
    progress_tx: Option<ExecProgressSender>,
    tool_call_id: &str,
    display_name: &str,
    spec: &SandboxSpec,
    command_text: &str,
) -> Result<ExecOutput, ToolExecutionError> {
    let _ = command_text;
    let overlay = crate::process::exec::env_overlay::snapshot();
    let caller = env.unwrap_or(&[]);
    let redactions = collect_redactions(env, &overlay);

    if !spec.enabled {
        let error = MxcError::invalid_request(
            "Windows MXC execution requires an enabled sandbox spec",
        );
        return Err(tool_error("prepare", &error, &redactions));
    }
    if argv.is_empty() {
        let error = MxcError::invalid_request("sandbox argv must not be empty");
        return Err(tool_error("prepare", &error, &redactions));
    }

    let scratch = match MxcScratch::create("exec") {
        Ok(scratch) => scratch,
        Err(error) => return Err(tool_error("prepare", &error, &redactions)),
    };
    let scratch_path = scratch.path().to_path_buf();

    let prepared = (|| -> Result<MxcRunRequest, MxcError> {
        let toolchain = super::mxc_toolchain::resolve_from_host();
        let argv = sandbox_argv(argv, &toolchain)?;
        let minimal = super::direct::minimal_child_env();
        let forced = super::direct::forced_child_env();
        let environment = build_environment(
            &scratch_path,
            &MxcEnvLayers {
                minimal: &minimal,
                overlay: &overlay,
                caller,
                forced: &forced,
            },
            &toolchain,
        )?;
        let cwd_path = resolve_cwd(cwd, spec, &scratch_path)?;
        let mut timeout = Duration::from_secs(timeout_secs.max(1));
        if let Some(handoff_secs) = background_after_secs.filter(|secs| *secs > 0) {
            // Sandboxed one-shot runs cannot be handed to the background process
            // registry (no host `std::process::Child` exists), so the handoff
            // deadline is enforced as the wall-clock limit: the tree is
            // terminated at whichever deadline comes first.
            timeout = timeout.min(Duration::from_secs(handoff_secs));
        }
        let mut request = MxcRunRequest::new(spec.clone(), argv, cwd_path, environment)
            .with_scratch(scratch_path.clone())
            .with_readonly(toolchain.readonly_paths().iter().cloned())
            .with_timeout(timeout)
            .with_redactions(redactions.iter().cloned());
        if let Some(flag) = cancel {
            request = request.with_cancel(flag);
        }
        Ok(request)
    })();

    let request = match prepared {
        Ok(request) => request,
        Err(error) => {
            scratch.cleanup(tool_call_id);
            return Err(tool_error("prepare", &error, &redactions));
        }
    };

    let started = Instant::now();
    let run = qaqh_sandbox::mxc::run_blocking(request);
    let elapsed = started.elapsed();
    let output = match run {
        Ok(output) => output,
        Err(error) => {
            scratch.cleanup(tool_call_id);
            return Err(tool_error("run", &error, &redactions));
        }
    };
    scratch.cleanup(tool_call_id);

    // Forward captured bytes to the progress channel and decode them with the
    // established UTF-8 -> OEM -> lossy policy. `run_blocking` captures the
    // complete streams internally, so progress is forwarded at completion.
    let progress_seq = Arc::new(AtomicU64::new(0));
    let stdout_out = decode_stream(
        &output.stdout,
        progress_tx.as_ref(),
        tool_call_id,
        ExecOutputStream::Stdout,
        &progress_seq,
    );
    let stderr_out = decode_stream(
        &output.stderr,
        progress_tx.as_ref(),
        tool_call_id,
        ExecOutputStream::Stderr,
        &progress_seq,
    );
    let protocol_dropped_bytes = progress_tx
        .as_ref()
        .map(|tx| tx.dropped_bytes())
        .unwrap_or(0);

    let (exit_code, timed_out, cancelled) = match output.outcome {
        MxcRunOutcome::Exited { code } => (Some(code), false, false),
        MxcRunOutcome::TimedOut => (None, true, false),
        MxcRunOutcome::Cancelled => (None, false, true),
    };
    if output.termination_unconfirmed {
        // MXC offers no structured acknowledgement that every descendant
        // drained; we only report that termination was requested.
        log::warn!(
            "[exec:mxc] termination requested; process-tree drain is unconfirmed \
             (tool_call_id={tool_call_id}, outcome={:?}, elapsed={elapsed:?})",
            output.outcome
        );
    }
    if timed_out && background_after_secs.is_some() {
        log::warn!(
            "[exec:mxc] background_after_secs is not supported for MXC one-shot execution; \
             the process tree was terminated at the handoff deadline (tool_call_id={tool_call_id})"
        );
    }
    if !output.warnings.is_empty() {
        log::warn!(
            "[exec:mxc] operational warnings (tool_call_id={tool_call_id}): {:?}",
            output.warnings
        );
    }

    let mut combined = String::new();
    if !stderr_out.is_empty() {
        combined.push_str(&stderr_out);
        if !stdout_out.is_empty() {
            combined.push('\n');
        }
    }
    combined.push_str(&stdout_out);
    let cleaned = strip_ansi(&combined);

    qaqh_sandbox::record_denial_if_any(
        qaqh_sandbox::SandboxBackend::WindowsProcessContainer,
        exit_code,
        &cleaned,
        tool_call_id,
        display_name,
        &redactions,
    );

    let total_chars = cleaned.chars().count();
    let (output_str, truncated) = if total_chars > max_output_chars as usize {
        (char_truncate(&cleaned, max_output_chars), true)
    } else {
        (cleaned, false)
    };

    Ok(ExecOutput {
        status: if cancelled {
            "cancelled".to_string()
        } else {
            "completed".to_string()
        },
        command: display_name.to_string(),
        exit_code,
        output: output_str,
        stdout: strip_ansi(&stdout_out),
        stderr: strip_ansi(&stderr_out),
        truncated,
        timed_out,
        cancelled,
        process_id: None,
        output_omitted_bytes: 0,
        protocol_dropped_bytes,
    })
}
