#![cfg_attr(not(test), forbid(unsafe_code))]

use std::sync::Arc;

use qaqh_tools::process::exec_session::capture::ExecOutputWatermark;
use qaqh_tools::process::exec_session::{
    ExecManagerError, ExecManagerErrorKind, ExecSessionManager, ExecSessionPoll,
    ExecSessionPublisher, ExecSessionResult, ExecSessionStart,
};
use qaqh_session::owner::ToolLifecycle;

#[derive(Clone)]
pub(crate) struct OwnerExecPublisher {
    pub(crate) lifecycle: ToolLifecycle,
}

impl std::fmt::Debug for OwnerExecPublisher {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("OwnerExecPublisher")
    }
}

impl ExecSessionPublisher for OwnerExecPublisher {
    fn upsert(&self, view: qaqh_tools::process::exec_session::manager::ExecSessionView) {

        self.lifecycle
            .exec_session_upsert(qaqh_session::owner::ExecSessionUpsert {
                exec_session_id: view.id.clone(),
                owner_session_id: view.owner_session_id.clone(),
                origin_turn_id: view.origin_turn_id.clone(),
                origin_call_id: view.origin_call_id.clone(),
                tty: view.tty,
                command: view.command.clone(),
                cwd: view.cwd.clone(),
                state: view.state.clone(),
                started_at_ms: view.started_at_ms,
                finished_at_ms: view.finished_at_ms,
                next_offset: view.next_offset,
                output_complete: view.output_complete,
                output_preview: view.output_preview.clone(),
                preview_start_offset: view.preview_start_offset,
                capture_omitted_bytes: view.capture_omitted_bytes,
                stream_dropped_bytes: view.stream_dropped_bytes,
            });
    }

    fn output(
        &self,
        exec_session_id: &qaqh_tool_core::ExecSessionId,
        start_offset: u64,
        end_offset: u64,
        source: qaqh_protocol::ExecOutputSource,
        text: String,
        watermark: &ExecOutputWatermark,
        stream_dropped_bytes: u64,
    ) {

        let _ = source;
        self.lifecycle.exec_session_output(
            exec_session_id.as_str(),
            start_offset,
            end_offset,
            text,
            watermark.next_offset,
            Arc::clone(&watermark.preview),
            watermark.preview_start_offset,
            watermark.capture_omitted_bytes,
            stream_dropped_bytes,
        );
    }

    fn finish(
        &self,
        view: qaqh_tools::process::exec_session::manager::ExecSessionView,
        transcript: String,
        truncated: bool,
    ) {
        self.lifecycle
            .exec_session_finished(qaqh_session::owner::ExecSessionSettlement {
                exec_session_id: view.id.as_str().to_string(),
                state: view.state.clone(),
                finished_at_ms: view
                    .finished_at_ms
                    .unwrap_or_else(qaqh_session::db::util::now_ms),
                output_complete: view.output_complete,
                output_content_id: None,
                output_text: (!transcript.is_empty()).then_some(transcript),
                output_truncated: truncated,
                output_preview: view.output_preview,
                preview_start_offset: view.preview_start_offset,
            });
    }
}

#[derive(Debug)]
pub(crate) struct SessionExecHost {
    pub(crate) manager: Arc<ExecSessionManager>,
    pub(crate) publisher: Arc<OwnerExecPublisher>,
    pub(crate) origin_turn_id: String,
    pub(crate) spill: Arc<crate::spill_gate::ExecSpillGate>,
}

impl qaqh_tools::workspace::tool_api::ExecSessionHost for SessionExecHost {
    fn exec_command(
        &self,
        context: &qaqh_tools::workspace::tool_api::ToolCallContext,
        request: qaqh_tools::workspace::tool_api::ExecCommandRequest,
    ) -> Result<qaqh_tools::workspace::tool_api::ExecCommandResult, qaqh_tools::workspace::tool_api::ToolError>
    {
        let mut result = self
            .manager
            .start(
                ExecSessionStart {
                    owner_session_id: context.session_id.clone(),
                    origin_turn_id: self.origin_turn_id.clone(),
                    origin_call_id: context.call_id.clone(),
                    command: request.command,
                    cwd: request.cwd,
                    argv: request.argv,
                    env: request.env,
                    tty: request.tty,
                    timeout_ms: request.timeout_ms,
                    yield_time_ms: request.yield_time_ms,
                    max_output_bytes: request.max_output_chars as usize * 4,
                    cancellation: context.cancellation.shared_flag(),
                    sandbox_spec: request
                        .sandbox_spec
                        .or_else(|| Some(context.sandbox_spec().clone())),
                },
                self.publisher.clone(),
            )
            .map_err(exec_manager_error)?;

        crate::spill_gate::admit_model_face(&self.spill, &self.publisher.lifecycle, &mut result);
        Ok(exec_result_to_tool_core(result))
    }

    fn write_stdin(
        &self,
        context: &qaqh_tools::workspace::tool_api::ToolCallContext,
        request: qaqh_tools::workspace::tool_api::WriteStdinRequest,
    ) -> Result<qaqh_tools::workspace::tool_api::ExecCommandResult, qaqh_tools::workspace::tool_api::ToolError>
    {
        let mut result = self
            .manager
            .poll(ExecSessionPoll {
                exec_session_id: request.exec_session_id,
                owner_session_id: context.session_id.clone(),
                chars: request.chars,
                yield_time_ms: request.yield_time_ms,
                max_output_bytes: request.max_output_chars as usize * 4,
                cancellation: context.cancellation.shared_flag(),
            })
            .map_err(exec_manager_error)?;

        crate::spill_gate::admit_model_face(&self.spill, &self.publisher.lifecycle, &mut result);
        Ok(exec_result_to_tool_core(result))
    }
}

fn exec_result_to_tool_core(
    result: ExecSessionResult,
) -> qaqh_tools::workspace::tool_api::ExecCommandResult {
    qaqh_tools::workspace::tool_api::ExecCommandResult {
        outcome: result.outcome,
        exec_session_id: result.exec_session_id,
        output: result.output,
        output_truncated: result.output_truncated,
        omitted_bytes: result.omitted_bytes,
        exit_code: result.exit_code,
        timed_out: result.timed_out,
        cancelled: result.cancelled,
        input_bytes_written: result.input_bytes_written,
        resource_oom: result.resource_oom,
        log_path: result.log_path,
    }
}

fn exec_manager_error(error: ExecManagerError) -> qaqh_tools::workspace::tool_api::ToolError {
    use qaqh_tools::workspace::tool_api::ToolErrorKind;
    let kind = match error.kind {
        ExecManagerErrorKind::QuotaExceeded | ExecManagerErrorKind::Shutdown => {
            ToolErrorKind::Unavailable
        }
        ExecManagerErrorKind::NotFound => ToolErrorKind::NotFound,
        ExecManagerErrorKind::WrongOwner => ToolErrorKind::PermissionDenied,
        ExecManagerErrorKind::InputUnsupported | ExecManagerErrorKind::InputTooLarge => {
            ToolErrorKind::InvalidArguments
        }
        ExecManagerErrorKind::InputWrite | ExecManagerErrorKind::Spawn => ToolErrorKind::Execution,
    };
    let mut tool_error = qaqh_tools::workspace::tool_api::ToolError::new(kind, error.message);
    tool_error.retryable = matches!(
        error.kind,
        ExecManagerErrorKind::QuotaExceeded | ExecManagerErrorKind::Shutdown
    );
    if error.bytes_written > 0 {
        tool_error.details = Some(serde_json::json!({
            "input_bytes_written": error.bytes_written,
            "input_may_have_been_applied": true,
        }));
    }
    tool_error
}
