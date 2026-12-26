#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_session::owner::ToolSettlement;

use crate::tool_job::{PreparedCall, ToolExecOutput, ToolFailure, ToolRequest, WorkspaceToolPort};
use crate::tool_settlement::{
    cancelled_settlement, code_delta_of, diff_of, effect_infos, exec_error_terminal,
    failed_settlement, failure_view, outcome_status_and_failure, run_metrics, v3_view,
};

impl WorkspaceToolPort {
    pub async fn execute(
        &self,
        request: &ToolRequest,
        cancel: qaqh_tools::workspace::tool_api::CancellationToken,
    ) -> Result<ToolExecOutput, ToolFailure> {
        let args_json = String::from_utf8(request.args.clone()).ok();
        if cancel.is_cancelled() {
            self.lifecycle.settled(
                &request.call_id,
                &request.tool_name,
                args_json.clone(),
                cancelled_settlement("cancelled before dispatch"),
            );
            return Err(ToolFailure::NotStarted("cancelled before dispatch".into()));
        }
        let PreparedCall {
            context,
            invocation,
            policy,
            args_hash,
        } = match self.prepare(request) {
            Ok(prepared) => prepared,
            Err(failure) => {
                self.settle_failure(request, args_json.as_deref(), &failure);
                return Err(failure);
            }
        };

        let mut user_approved_challenge = false;
        let authorized = match qaqh_tools::workspace::admit_with_context(
            invocation,
            &context,
            &policy.trusted_dirs,
        ) {
            qaqh_tools::workspace::Admission::Authorized(call) => call,
            qaqh_tools::workspace::Admission::Denied(reason) => {
                self.lifecycle.settled(
                    &request.call_id,
                    &request.tool_name,
                    args_json.clone(),
                    failed_settlement("permission_denied", &reason, None, None),
                );
                return Err(ToolFailure::Denied(reason));
            }
            qaqh_tools::workspace::Admission::ApprovalRequired(challenge) => {
                let single_grant = self
                    .approvals
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&request.execution_id);
                if let Some(grant) = single_grant {
                    let normalized_ws =
                        qaqh_tools::workspace::resolve_target_path(policy.workspace_root.clone());
                    let grant_ws = qaqh_tools::workspace::resolve_target_path(grant.workspace_root);
                    if grant.call_id != request.call_id
                        || grant.execution_id != request.execution_id
                        || grant.args_hash != args_hash
                        || grant_ws != normalized_ws
                    {
                        let reason =
                            "approval grant does not match execution identity, arguments, or workspace"
                                .to_string();
                        self.lifecycle.settled(
                            &request.call_id,
                            &request.tool_name,
                            args_json.clone(),
                            failed_settlement("permission_denied", &reason, None, None),
                        );
                        return Err(ToolFailure::Denied(reason));
                    }
                } else if !self.is_session_approved(&challenge) {
                    let reason = format!(
                        "permission approval required or revoked for {}",
                        request.tool_name
                    );
                    self.lifecycle.settled(
                        &request.call_id,
                        &request.tool_name,
                        args_json.clone(),
                        failed_settlement("permission_denied", &reason, None, None),
                    );
                    return Err(ToolFailure::Denied(reason));
                }
                user_approved_challenge = true;
                match challenge.approve(true) {
                    Ok(call) => call,
                    Err(err) => {
                        let reason = format!("approval challenge rejected: {err:?}");
                        self.lifecycle.settled(
                            &request.call_id,
                            &request.tool_name,
                            args_json.clone(),
                            failed_settlement("permission_denied", &reason, None, None),
                        );
                        return Err(ToolFailure::Denied(reason));
                    }
                }
            }
        };

        if cancel.is_cancelled() {
            self.lifecycle.settled(
                &request.call_id,
                &request.tool_name,
                args_json.clone(),
                cancelled_settlement("cancelled before handler start"),
            );
            return Err(ToolFailure::NotStarted(
                "cancelled before handler start".into(),
            ));
        }

        let mut context = context;
        // B7 / P0-9：批准只替代“本次审批”，不得隐式开网。非提权 exec 获批（Once /
        // Session / Persistent 任一来源）保持原 sandbox_spec（network 不变）；只有
        // 带 `escalate_reason` 的 exec_command 获批后沿用既有的
        // `SandboxSpec::disabled()` 语义，且仅作用于本次调用的 context。
        context.sandbox_spec = crate::tool_job::approved_exec_sandbox_spec(
            &context.sandbox_spec,
            authorized.tool_name(),
            authorized.args(),
            user_approved_challenge,
        );
        let (write_spec, widened_fs_worker) = match crate::tool_job::approved_write_sandbox_spec(
            &context.sandbox_spec,
            authorized.tool_name(),
            authorized.category(),
            authorized.resources(),
            &context.workspace_root,
            user_approved_challenge,
        ) {
            Ok(res) => res,
            Err(reason) => {
                self.lifecycle.settled(
                    &request.call_id,
                    &request.tool_name,
                    args_json.clone(),
                    failed_settlement("permission_denied", &reason, None, None),
                );
                return Err(ToolFailure::Denied(reason));
            }
        };
        context.sandbox_spec = write_spec;
        context.cancellation = cancel;

        let run = self
            .lifecycle
            .started(&request.call_id, &request.tool_name, args_json.clone());

        let causal = self.causal_seed_for_turn(&request.turn_id);
        let session_id_for_evict = context.session_id.clone();
        let exec_result = qaqh_tools::workspace::execution::dispatch_authorized_v2_with_causal(
            authorized,
            context,
            &self.manager,
            causal,
        )
        .await;
        if widened_fs_worker {
            qaqh_tool_fs::sandbox_fs::evict_session(&session_id_for_evict);
            #[cfg(all(feature = "local-exec", windows))]
            qaqh_tool_exec::exec_session::iso_pty_session::evict_session(&session_id_for_evict);
        }
        let exec_result = match exec_result {
            Some(result) => result,
            None => {
                let metrics = run_metrics(&run);
                self.lifecycle.finished(
                    run,
                    failed_settlement(
                        "unknown_tool",
                        &format!("[ERROR] Unknown tool: {}", request.tool_name),
                        None,
                        Some(metrics),
                    ),
                );
                return Err(ToolFailure::NotStarted(format!(
                    "[ERROR] Unknown tool: {}",
                    request.tool_name
                )));
            }
        };

        let mut committed_a2ui_revision: Option<(String, u64)> = None;
        if request.tool_name == "a2ui" {
            if exec_result.success {
                match args_json
                    .as_deref()
                    .ok_or_else(|| "missing a2ui args_json".to_string())
                    .and_then(extract_a2ui_surface_op)
                {
                    Ok(op) => {
                        let sid = op.surface_id().to_string();
                        match self.lifecycle.commit_a2ui_surface_op(op).await {
                            Ok(revision) => committed_a2ui_revision = Some((sid, revision)),
                            Err(reason) => {
                                let msg = format!("a2ui surface commit rejected: {reason}");
                                let metrics = run_metrics(&run);
                                self.lifecycle.finished(
                                    run,
                                    failed_settlement(
                                        "surface_commit_rejected",
                                        &msg,
                                        Some(msg.clone()),
                                        Some(metrics),
                                    ),
                                );
                                return Err(ToolFailure::TerminalError {
                                    message: msg,
                                    structured: None,
                                });
                            }
                        }
                    }
                    Err(reason) => {
                        let msg = format!("a2ui surface extract failed: {reason}");
                        let metrics = run_metrics(&run);
                        self.lifecycle.finished(
                            run,
                            failed_settlement(
                                "surface_extract_failed",
                                &msg,
                                Some(msg.clone()),
                                Some(metrics),
                            ),
                        );
                        return Err(ToolFailure::TerminalError {
                            message: msg,
                            structured: None,
                        });
                    }
                }
            } else if let Some(sid) = args_json
                .as_deref()
                .and_then(extract_a2ui_create_surface_id)
            {
                self.lifecycle.rollback_ephemeral_surface(sid);
            }
        }
        let contract_outcome = exec_result.outcome.clone();
        if let Some(outcome) = &contract_outcome {
            let metrics = run_metrics(&run);
            let (status, outcome_failure) = outcome_status_and_failure(outcome);
            let failure = exec_result
                .failure
                .clone()
                .map(failure_view)
                .or(outcome_failure);
            let mut view = exec_result.view.clone().map(v3_view);
            if let Some((sid, revision)) = committed_a2ui_revision.clone() {
                view = Some(qaqh_protocol::ToolArtifactView::SurfaceAck {
                    surface_id: sid,
                    revision,
                });
            }
            self.lifecycle.finished(
                run,
                ToolSettlement {
                    call_id: request.call_id.clone(),
                    tool_name: request.tool_name.clone(),
                    args_json: args_json.clone(),
                    status,
                    output_text: Some(exec_result.content.clone()),
                    output_truncated: false,
                    diff_text: diff_of(&exec_result),
                    metrics: Some(metrics),
                    code_delta: code_delta_of(&exec_result),
                    effects: effect_infos(&exec_result),
                    view,
                    failure,
                    exec_session_id: outcome
                        .exec_session_id()
                        .map(|id| id.as_str().to_string()),
                    interaction_id: None,
                },
            );
            return Ok(ToolExecOutput {
                text: exec_result.content,
                images: exec_result.result.images,
            });
        }

        if exec_result.success {
            let metrics = run_metrics(&run);
            let mut view = exec_result.view.clone().map(v3_view);
            if let Some((sid, revision)) = committed_a2ui_revision {
                view = Some(qaqh_protocol::ToolArtifactView::SurfaceAck {
                    surface_id: sid,
                    revision,
                });
            }
            self.lifecycle.finished(
                run,
                ToolSettlement {
                    call_id: request.call_id.clone(),
                    tool_name: request.tool_name.clone(),
                    args_json: args_json.clone(),
                    status: "succeeded",
                    output_text: Some(exec_result.content.clone()),
                    output_truncated: false,
                    diff_text: diff_of(&exec_result),
                    metrics: Some(metrics),
                    code_delta: code_delta_of(&exec_result),
                    effects: effect_infos(&exec_result),
                    view,
                    failure: None,
                    exec_session_id: None,
                    interaction_id: None,
                },
            );
            return Ok(ToolExecOutput {
                text: exec_result.content,
                images: exec_result.result.images,
            });
        }

        let err_code = exec_result
            .result
            .error
            .as_ref()
            .map(|e| e.code.as_str())
            .unwrap_or("");
        match err_code {
            "permission_denied" | "blocked_by_mode" | "session_mismatch" | "workspace_mismatch"
            | "resource_mismatch" => {
                let terminal = exec_error_terminal(&run, &exec_result);
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::Denied(exec_result.content))
            }
            "manager_unavailable"
            | "runtime_not_initialized"
            | "audit_unavailable"
            | "cancelled_before_start" => {
                let terminal = exec_error_terminal(&run, &exec_result);
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::NotStarted(exec_result.content))
            }
            "partial" | "audit_quarantined" | "tool_panicked" => {
                let terminal = exec_error_terminal(&run, &exec_result);
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::AfterStart(exec_result.content))
            }
            "cancelled" if !request.read_only => {

                let terminal = ToolSettlement {
                    call_id: request.call_id.clone(),
                    tool_name: request.tool_name.clone(),
                    args_json: args_json.clone(),
                    status: "indeterminate",
                    output_text: Some(exec_result.content.clone()),
                    output_truncated: false,
                    diff_text: diff_of(&exec_result),
                    metrics: Some(run_metrics(&run)),
                    code_delta: code_delta_of(&exec_result),
                    effects: effect_infos(&exec_result),
                    view: None,
                    failure: None,
                    exec_session_id: None,
                    interaction_id: None,
                };
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::AfterStart(exec_result.content))
            }
            "cancelled" => {
                let terminal = cancelled_settlement(&exec_result.content);
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::Denied(exec_result.content))
            }
            _ => {
                let terminal = exec_error_terminal(&run, &exec_result);
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::TerminalError {
                    message: exec_result.content,
                    structured: exec_result.failure_v2,
                })
            }
        }
    }
}

fn extract_a2ui_surface_op(
    args_json: &str,
) -> Result<qaqh_protocol::a2ui::A2uiSurfaceOp, String> {
    let value: serde_json::Value =
        serde_json::from_str(args_json).map_err(|error| format!("invalid args JSON: {error}"))?;
    let op_value = value
        .get("op")
        .ok_or_else(|| "missing `op` envelope in a2ui args".to_string())?;
    qaqh_tools::workspace::a2ui::compile_surface_op(op_value)
        .map_err(|error| format!("{} ({})", error.detail, error.hint))
}

fn extract_a2ui_create_surface_id(args_json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(args_json).ok()?;
    let op = value.get("op")?.as_object()?;
    if op.get("type")?.as_str()? != "CreateSurface" {
        return None;
    }
    let sid = op.get("surfaceId")?.as_str()?;
    (!sid.trim().is_empty()).then(|| sid.to_string())
}

#[cfg(test)]
mod tests {
    use super::extract_a2ui_surface_op;
    use qaqh_protocol::a2ui::A2uiSurfaceOp;

    #[test]
    fn extract_a2ui_surface_op_unwraps_op_envelope_and_fails_closed_when_missing() {
        let wrapped = r#"{
            "op": {
                "type": "CreateSurface",
                "surfaceId": "demo-dashboard",
                "catalogId": "qaqh.a2ui.v1",
                "rootId": "root",
                "components": [{ "id": "root", "type": "Text", "text": "ok" }]
            }
        }"#;
        let raw_value: serde_json::Value = serde_json::from_str(wrapped).unwrap();
        assert!(
            qaqh_tools::workspace::a2ui::compile_surface_op(&raw_value).is_err(),
            "passing wrapped {{op: ...}} directly to compile_surface_op fails (regression root cause)"
        );
        let op = extract_a2ui_surface_op(wrapped).expect("must extract CreateSurface from op envelope");
        assert!(matches!(
            op,
            A2uiSurfaceOp::CreateSurface { surface_id, .. } if surface_id == "demo-dashboard"
        ));
        assert!(
            extract_a2ui_surface_op(r#"{"type":"DeleteSurface","surfaceId":"x"}"#).is_err(),
            "missing `op` envelope must fail closed"
        );
    }
}
