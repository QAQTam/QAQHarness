//! [`WorkspaceToolPort`] 的执行面(v4.10 P5-2 自 tool_job.rs 拆出):
//! 授权重估 → 取消投影 → v2 调度 → 契约终态结算(真实工具调用的
//! view/failure 由 `dispatch_authorized_v2_with_causal` 透传,禁止恒传 None)。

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
        cancel: qaqh_workspace::tool_api::CancellationToken,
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
        let authorized = match qaqh_workspace::admit_with_context(
            invocation,
            &context,
            &policy.trusted_dirs,
        ) {
            qaqh_workspace::Admission::Authorized(call) => call,
            qaqh_workspace::Admission::Denied(reason) => {
                self.lifecycle.settled(
                    &request.call_id,
                    &request.tool_name,
                    args_json.clone(),
                    failed_settlement("permission_denied", &reason, None, None),
                );
                return Err(ToolFailure::Denied(reason));
            }
            qaqh_workspace::Admission::ApprovalRequired(challenge) => {
                let single_grant = self
                    .approvals
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&request.execution_id);
                if let Some(grant) = single_grant {
                    let normalized_ws =
                        qaqh_workspace::resolve_target_path(policy.workspace_root.clone());
                    let grant_ws = qaqh_workspace::resolve_target_path(grant.workspace_root);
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
        if user_approved_challenge && authorized.tool_name() == "exec_command" {
            let escalated = authorized
                .args()
                .get("with_escalated_permissions")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            if escalated {
                context.sandbox_spec = qaqh_workspace::tool_api::SandboxSpec::disabled();
            } else {
                context.sandbox_spec.network =
                    qaqh_workspace::tool_api::SandboxSpec::disabled().network;
            }
        }
        context.cancellation = cancel;

        // 进入实际执行:E09/E10 断点接通——直通 sender 注入 exec 处理器,
        // 实时输出经 owner 泵转成 tool.output.delta;终态带结构化结果与 effects。
        // P0-2：会话私有 manager 与 fold policy 显式携带，不再安装任何
        // 线程态 ambient 视图（ToolExecutionScope/install 已退役）。
        let run = self
            .lifecycle
            .started(&request.call_id, &request.tool_name, args_json.clone());
        // v4.9 P4-4：v2 唯一执行入口。None = 注册表未注入或工具不在册——
        // Fail-Closed 按 NotStarted 收口（v1 catch_unwind 回落已随 v1 SDK 处决；
        // 工具 panic 在调度器内被 tokio JoinError 捕获并收敛为 tool_panicked 终态）。
        let causal = self.causal_seed_for_turn(&request.turn_id);
        let exec_result = match qaqh_workspace::execution::dispatch_authorized_v2_with_causal(
            authorized,
            context,
            &self.manager,
            causal,
        )
        .await
        {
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

        // 契约 outcome 是唯一终态权威(spec §4.2):typed 执行器直接给出
        // completed/yielded/failed 等事实;不再从模型正文 JSON 推断
        // backgrounded/process_id(E03 已删)。
        let contract_outcome = exec_result.outcome.clone();
        if let Some(outcome) = &contract_outcome {
            let metrics = run_metrics(&run);
            let (status, outcome_failure) = outcome_status_and_failure(outcome);
            let failure = exec_result
                .failure
                .clone()
                .map(failure_view)
                .or(outcome_failure);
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
                    view: exec_result.view.clone().map(v3_view),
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
                    view: exec_result.view.clone().map(v3_view),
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
                // 取消但效果不可确认:interrupted/execution_unconfirmed,
                // 不把发出取消信号当已取消(spec §8.1)。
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
                Err(ToolFailure::TerminalError(exec_result.content))
            }
        }
    }
}

