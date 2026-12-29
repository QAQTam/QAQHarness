#![cfg_attr(not(test), forbid(unsafe_code))]

use std::sync::Arc;

use qaqh_protocol::AssistantBlockKind;
use qaqh_session::owner::SessionOwner;

use crate::ports::{BoxFuture, ProviderPort, ProviderRequest};
use crate::progress::{ProgressSink};
use crate::provider_job::{self, ProviderOutcome};
use crate::session_loop::SessionLoop;

pub(crate) fn clone_outcome(outcome: &ProviderOutcome) -> ProviderOutcome {
    ProviderOutcome {
        evidence: outcome.evidence,
        message: outcome.message.clone(),
        usage: outcome.usage.clone(),
        generated_ms: outcome.generated_ms,
        stop_reason: outcome.stop_reason.clone(),
        finish: outcome.finish,
        incomplete_reason: outcome.incomplete_reason.clone(),
        partial_text: outcome.partial_text.clone(),
        partial_reasoning: outcome.partial_reasoning.clone(),
        partial_tools: outcome.partial_tools.clone(),
        error: outcome.error.clone(),
        cancelled: outcome.cancelled,
        failure_kind: outcome.failure_kind,
        error_kind: outcome.error_kind,
    }
}

pub(crate) struct OwnerSink {
    owner: Arc<SessionOwner>,
}

impl OwnerSink {
    pub(crate) fn new(owner: Arc<SessionOwner>) -> Self {
        Self { owner }
    }
}

impl ProgressSink for OwnerSink {
    fn assistant_block(&self, update: crate::progress::AssistantProgress<'_>) {
        let block_kind = match update.kind {
            crate::progress::ProgressBlockKind::Reasoning => AssistantBlockKind::Reasoning,
            crate::progress::ProgressBlockKind::Answer => AssistantBlockKind::Text,
        };
        self.owner.message_delta(update.block_id, block_kind, update.text);
    }

    fn tool_input(&self, update: crate::progress::ToolInputProgress<'_>) {
        self.owner.tool_arguments_delta(
            update.call_id,
            update.tool_name,
            update.args,
            update.lines_added,
            update.lines_removed,
            update.target_files,
            update.description,
            update.target_summary,
            update.args_complete,
        );
    }

    fn retrying(&self, update: crate::progress::RetryingProgress<'_>) {
        self.owner.provider_retrying(
            update.attempt,
            update.max_attempts,
            update.delay_secs,
            update.error,
        );
    }

    fn attempt_finished(&self, _turn_id: &str, _block_ids: &[String], _call_ids: &[String]) {

    }

    fn surface_op(&self, op: qaqh_protocol::a2ui::A2uiSurfaceOp) {
        self.owner.emit_surface_op(op);
    }

    fn rollback_ephemeral_surface(&self, surface_id: String) {
        self.owner.rollback_ephemeral_surface(surface_id);
    }
}

impl ProviderPort for SessionLoop {
    fn run_round(&self, request: ProviderRequest) -> BoxFuture<'static, ProviderOutcome> {
        let spec = crate::tool_discovery::apply_deferred_projection(self, self.current_spec());
        let session_id = self.session_id().to_string();
        let ProviderRequest {
            messages,
            cancel,
            progress,
            text_seed,
            ..
        } = request;
        Box::pin(provider_job::run_round(
            spec,
            messages,
            session_id,
            cancel,
            progress,
            text_seed,
        ))
    }
}
