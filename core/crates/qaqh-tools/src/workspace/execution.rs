
use crate::workspace::authorization::{Admission, AuthorizedToolCall, ToolInvocation, admit};
use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::workspace::permission::PermissionLevel;
use crate::workspace::tool_api::{CancellationToken, SandboxMode, ToolCallContext, ToolCallSource};

pub(crate) const EXEC_MAX_OUTPUT_CHARS: u32 = 16_000;

#[derive(Debug)]
pub struct ToolExecResult {
    pub content: String,
    pub success: bool,
    pub result: crate::workspace::ToolOutputPayload,
    pub code_delta: Option<crate::code_delta::CodeDeltaRecord>,
    pub effects: Vec<crate::workspace::ToolEffect>,

    pub outcome: Option<qaqh_tool_core::ToolCallOutcome>,

    pub view: Option<qaqh_tool_core::v2::V3ToolView>,

    pub failure: Option<qaqh_tool_core::v2::V3ToolFailure>,

    pub failure_v2: Option<qaqh_tool_core::v2::ToolFailure>,
}

pub fn wire_tool_result(text: &str, ok: bool) -> qaqh_tool_core::ToolOutputPayload {
    if ok {
        qaqh_tool_core::ToolOutputPayload::ok(text)
    } else {
        qaqh_tool_core::ToolOutputPayload::error(text)
    }
}

pub async fn execute_with_context(
    name: &str,
    args: &str,
    tool_call_id: &str,
    progress_tx: Option<crate::workspace::ExecProgressSender>,
    ctx: &crate::workspace::runtime::ToolCtx,
) -> ToolExecResult {
    let started = Instant::now();

    if ctx.session_id.is_empty() {
        return failure(name, crate::workspace::WorkspaceToolError::RuntimeNotInitialized);
    }
    let call_id = if tool_call_id.is_empty() {
        format!(
            "agent_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        )
    } else {
        tool_call_id.to_string()
    };
    let resolved_name = name.to_owned();
    let args: serde_json::Value = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(error) => {
            let error = crate::workspace::WorkspaceToolError::InvalidArgs {
                message: error.to_string(),
            };
            let audit_invocation = ToolInvocation {
                session_id: ctx.session_id.clone(),
                call_id,
                tool_name: resolved_name.clone(),
                args: serde_json::Value::Null,
                category: crate::workspace::runtime::lookup_category(&resolved_name)
                    .unwrap_or(crate::workspace::permission::ToolCategory::Write),
            };
            audit_rejected(
                &audit_invocation,
                "rejected",
                error.code(),
                Some(&error.to_string()),
                Some(ctx.permission_level),
                matches!(ctx.sandbox, Some(SandboxMode::AutonomousSandbox)),
                started,
            );
            return failure(&resolved_name, error);
        }
    };

    let workspace_root = match ctx.workspace_root.as_deref() {
        Some(root) if !root.is_empty() && root != "." => {
            crate::workspace::permission::resolve_target_path(std::path::PathBuf::from(root))
        }
        _ => crate::workspace::runtime::active_workspace_root(),
    };

    let category = crate::workspace::runtime::lookup_category(&resolved_name)
        .unwrap_or(crate::workspace::permission::ToolCategory::Write);
    let invocation = ToolInvocation {
        session_id: ctx.session_id.clone(),
        call_id,
        tool_name: resolved_name.clone(),
        args,
        category,
    };

    let audit_invocation = invocation.clone();

    match admit(
        invocation,
        ctx.permission_level,
        &workspace_root,
        &HashSet::new(),
    ) {
        Admission::Authorized(authorized) => {

            let permission_level = PermissionLevel::from_u8(ctx.permission_level);
            let context_workspace = {
                if ctx.workspace_root.is_none() || ctx.workspace_root.as_deref() == Some(".") {
                    authorized.workspace_root().to_path_buf()
                } else {
                    workspace_root.clone()
                }
            };
            let mut context = ToolCallContext {
                call_id: authorized.call_id().to_string(),
                session_id: ctx.session_id.clone(),
                workspace_root: context_workspace.clone(),
                permission_level,
                sandbox: ctx.sandbox.unwrap_or(SandboxMode::Main),
                sandbox_spec: crate::workspace::tool_api::SandboxSpec::for_permission(
                    context_workspace,
                    permission_level,
                    true,
                ),
                exec_default_shell: None,
                exec_max_output_chars: None,
                timeout: Duration::ZERO,
                cancellation: CancellationToken::new(),
                exec_progress: progress_tx,
                exec_host: None,
                official_web: None,
                source: ToolCallSource::Model,
            };
            context.exec_max_output_chars = Some(EXEC_MAX_OUTPUT_CHARS);

            if let Some(manager) = crate::workspace::runtime::process_manager_arc() {
                return dispatch_authorized_v2(authorized, context, &manager)
                    .await
                    .unwrap_or_else(|| {
                        failure(
                            &resolved_name,
                            crate::workspace::WorkspaceToolError::UnknownTool {
                                name: resolved_name.clone(),
                            },
                        )
                    });
            }
            failure(&resolved_name, crate::workspace::WorkspaceToolError::RuntimeNotInitialized)
        }
        Admission::ApprovalRequired(challenge) => {
            let error = crate::workspace::WorkspaceToolError::PermissionDenied {
                reason: challenge.reason().to_string(),
            };
            audit_rejected(
                &audit_invocation,
                "challenge_required",
                error.code(),
                Some(challenge.reason()),
                Some(ctx.permission_level),
                matches!(ctx.sandbox, Some(SandboxMode::AutonomousSandbox)),
                started,
            );
            failure(&resolved_name, error)
        }
        Admission::Denied(reason) => {
            let error = crate::workspace::WorkspaceToolError::PermissionDenied {
                reason: reason.clone(),
            };
            audit_rejected(
                &audit_invocation,
                "rejected",
                error.code(),
                Some(&reason),
                Some(ctx.permission_level),
                matches!(ctx.sandbox, Some(SandboxMode::AutonomousSandbox)),
                started,
            );
            failure(&resolved_name, error)
        }
    }
}

fn audit_rejected(
    invocation: &ToolInvocation,
    outcome: &str,
    error_code: &str,
    reason: Option<&str>,
    permission_level: Option<u8>,
    sandbox: bool,
    started: Instant,
) {
    let entry = crate::workspace::audit::AuditEntry {
        ts: chrono::Utc::now().to_rfc3339(),
        user: "agent".into(),
        tool: invocation.tool_name.clone(),
        action: String::new(),
        args_hash: crate::workspace::audit::hash_args(&invocation.args),
        args_bytes: crate::workspace::audit::args_size(&invocation.args),
        status: "error".to_string(),
        elapsed_ms: started.elapsed().as_millis() as u64,
        kind: crate::workspace::audit::v2::AuditKind::ToolRejected,
        session: invocation.session_id.clone(),
        call_id: invocation.call_id.clone(),
        category: invocation.category.as_str().to_string(),
        permission_level,
        error_code: Some(error_code.to_string()),
        output_bytes: 0,
        retry_count: 0,
        effective_name: None,
        decision: Some(outcome.to_string()),

        decision_reason: reason.map(|text| text.chars().take(512).collect::<String>()),
        sandbox,
        objects: Vec::new(),
        causal: crate::workspace::audit::v2::CausalMeta {
            tool_origin: Some(crate::workspace::audit::v2::ToolOrigin::Native),
            terminal: Some(crate::workspace::audit::v2::TerminalState::Rejected),
            ..Default::default()
        },
    };
    if let Err(e) = crate::workspace::audit::append_audit(&entry) {
        log::error!(
            "audit: append rejected event for {} failed: {e}",
            invocation.tool_name
        );
    }
}

fn failure(_name: &str, error: crate::workspace::WorkspaceToolError) -> ToolExecResult {
    ToolExecResult {
        content: error.to_string(),
        success: false,
        result: error.into_result(),
        code_delta: None,
        effects: Vec::new(),
        outcome: None,
        view: None,
        failure: None,
        failure_v2: None,
    }
}

pub use crate::workspace::execution_audit::{AuditCausalSeed, audit_batch_skipped};
use crate::workspace::execution_audit::{
    audit_dispatch_success, audit_dispatch_terminal, audit_high_risk_result, causal_meta_for,
    effective_name_for, quarantine_entry, tool_origin_for,
};

#[allow(clippy::too_many_arguments)]
pub async fn dispatch_authorized_v2(
    call: AuthorizedToolCall,
    context: ToolCallContext,
    manager: &std::sync::Arc<std::sync::Mutex<crate::workspace::ToolManager>>,
) -> Option<ToolExecResult> {
    dispatch_authorized_v2_with_causal(call, context, manager, AuditCausalSeed::default()).await
}

#[allow(clippy::too_many_arguments)]
pub async fn dispatch_authorized_v2_with_causal(
    call: AuthorizedToolCall,
    context: ToolCallContext,
    manager: &std::sync::Arc<std::sync::Mutex<crate::workspace::ToolManager>>,
    causal: AuditCausalSeed,
) -> Option<ToolExecResult> {
    use qaqh_tool_core::v2::{
        DispatchCall, FoldPolicy, ToolDispatcher, project_model_for_tool, project_v3_failure,
        project_v3_view,
    };

    let started = Instant::now();
    let (invocation, mut authorized_resources, authorized_workspace, grant) = call.into_parts();
    let pre_bind_level = Some(context.permission_level as u8).filter(|level| *level > 0);
    let is_autonomous_sandbox = matches!(context.sandbox, SandboxMode::AutonomousSandbox);
    let name = invocation.tool_name.clone();

    let registry = {
        let manager = manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        manager.native_registry().cloned()
    }?;
    let Some(tool) = registry.snapshot().get(&name) else {
        return None;
    };
    let (category, risk, output_budget) = {
        let spec = tool.spec();
        (spec.category, spec.risk.clone(), spec.output_budget.clone())
    };

    let tool_scope = tool.resources(&invocation.args);
    let high_risk = matches!(
        category,
        qaqh_tool_core::permission::ToolCategory::Write
            | qaqh_tool_core::permission::ToolCategory::Exec
            | qaqh_tool_core::permission::ToolCategory::Net
    ) || tool_scope.requires_exclusive();

    let reject = |code: &str,
                  reason: String,
                  invocation: &ToolInvocation,
                  terminal: crate::workspace::audit::v2::TerminalState| {
        let result = audit_dispatch_terminal(
            invocation,
            started,
            &code,
            &reason,
            pre_bind_level,
            is_autonomous_sandbox,
            terminal,
            &causal,
        );
        if let Err(error) = result {
            log::error!(
                "audit: append v2 reject event for {} failed: {error}",
                invocation.tool_name
            );
        }
        let content = if reason.starts_with("[ERROR]") {
            reason.clone()
        } else {
            format!("[ERROR] {reason}")
        };
        ToolExecResult {
            content,
            success: false,
            result: crate::workspace::ToolOutputPayload::error_with(code, reason, false, None),
            code_delta: None,
            effects: Vec::new(),
            outcome: None,
            view: None,
            failure: None,
            failure_v2: None,
        }
    };
    if invocation.session_id != context.session_id {
        let invocation = invocation.clone();
        return Some(reject(
            "session_mismatch",
            "session mismatch — invocation does not match the execution context".into(),
            &invocation,
            crate::workspace::audit::v2::TerminalState::Rejected,
        ));
    }
    let context_workspace = crate::workspace::permission::resolve_target_path(context.workspace_root.clone());
    if context_workspace != authorized_workspace {
        let invocation = invocation.clone();
        return Some(reject(
            "workspace_mismatch",
            "workspace mismatch — active workspace changed after authorization".into(),
            &invocation,
            crate::workspace::audit::v2::TerminalState::Rejected,
        ));
    }
    let mut current_resources = crate::workspace::permission::extract_target_paths_in(
        &invocation.tool_name,
        &invocation.args,
        context.workspace_root.as_path(),
    );
    current_resources.sort();
    current_resources.dedup();
    authorized_resources.sort();
    authorized_resources.dedup();
    if current_resources != authorized_resources {
        let invocation = invocation.clone();
        return Some(reject(
            "resource_mismatch",
            "resource mismatch — declared resources changed after authorization".into(),
            &invocation,
            crate::workspace::audit::v2::TerminalState::Rejected,
        ));
    }
    if context.cancellation.is_cancelled() {
        let invocation = invocation.clone();
        return Some(reject(
            "cancelled_before_start",
            "cancelled before dispatch".into(),
            &invocation,
            crate::workspace::audit::v2::TerminalState::Cancelled,
        ));
    }

    let file_runtime = {
        let manager = manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        manager.file_runtime().clone()
    };

    let in_workspace = crate::workspace::safety::call_in_workspace(
        &invocation.args,
        &context.workspace_root,
        &risk,
        category,
    );
    if let crate::workspace::safety::SafetyVerdict::Block(reason) = crate::workspace::safety::SafetyPolicy::evaluate_tool_call(
        &name,
        &invocation.args,
        &context.workspace_root,
        risk,
        in_workspace,
    ) {
        let invocation = invocation.clone();
        return Some(reject(
            "safety_block",
            reason,
            &invocation,
            crate::workspace::audit::v2::TerminalState::Rejected,
        ));
    }

    let declared_resources: Vec<qaqh_tool_core::v2::ResourceAccess> = match tool_scope {
        qaqh_tool_core::v2::ResourceScope::Declared(resources) => resources,

        _ => Vec::new(),
    };
    let audit_objects = |after: bool| -> Vec<crate::workspace::audit::v2::AuditObject> {
        declared_resources
            .iter()
            .map(|access| {
                let (kind, path) = match access {
                    qaqh_tool_core::v2::ResourceAccess::NetworkHost { host } => {
                        ("net", host.clone())
                    }
                    access => ("file", access.key().to_string()),
                };
                let before_sha = (!after).then(|| file_runtime.last_hash(&path)).flatten();
                let after_sha = after.then(|| file_runtime.last_hash(&path)).flatten();
                crate::workspace::audit::v2::AuditObject {
                    kind: kind.to_string(),
                    path,
                    before_sha,
                    after_sha,
                }
            })
            .collect()
    };
    if high_risk {
        if crate::workspace::audit::is_quarantined() {
            return Some(failure(
                &name,
                crate::workspace::WorkspaceToolError::AuditQuarantined {
                    message: "audit store is quarantined; high-risk tool dispatch is blocked"
                        .into(),
                },
            ));
        }
        let origin = tool_origin_for(&name, &invocation.args);
        let intent_effective = effective_name_for(&origin);
        let intent = crate::workspace::audit::AuditEntry {
            ts: chrono::Utc::now().to_rfc3339(),
            user: "agent".into(),
            tool: name.clone(),
            action: String::new(),
            args_hash: crate::workspace::audit::hash_args(&invocation.args),
            args_bytes: crate::workspace::audit::args_size(&invocation.args),
            status: "pending".to_string(),
            elapsed_ms: started.elapsed().as_millis() as u64,
            kind: crate::workspace::audit::v2::AuditKind::ToolIntent,
            session: invocation.session_id.clone(),
            call_id: invocation.call_id.clone(),
            category: category.as_str().to_string(),
            permission_level: pre_bind_level,
            error_code: None,
            output_bytes: 0,
            retry_count: 0,
            effective_name: intent_effective,
            decision: Some(grant.as_str().to_string()),
            decision_reason: None,
            sandbox: is_autonomous_sandbox,
            objects: audit_objects(false),
            causal: causal_meta_for(&causal, &invocation, None, Vec::new(), Vec::new()),
        };
        if let Err(error) = crate::workspace::audit::append_audit_intent(&intent) {
            log::error!("audit: intent barrier failed for {name}: {error}");
            return Some(failure(
                &name,
                crate::workspace::WorkspaceToolError::AuditUnavailable {
                    message: format!("audit intent barrier failed: {error}"),
                },
            ));
        }
    }

    let mut dispatch_context = context.clone();
    if dispatch_context.exec_max_output_chars.is_none() {
        dispatch_context.exec_max_output_chars = Some(EXEC_MAX_OUTPUT_CHARS);
    }
    let dispatch_call = DispatchCall {
        call_id: invocation.call_id.clone(),
        tool,
        args: invocation.args.clone(),
    };
    let spawned = tokio::spawn(ToolDispatcher::dispatch(
        vec![dispatch_call],
        dispatch_context,
        context.cancellation.clone(),
    ));
    let outcomes = match spawned.await {
        Ok(outcomes) => outcomes,
        Err(join_error) => {
            let invocation = invocation.clone();
            return Some(reject(
                "tool_panicked",
                format!("dispatcher join failed: {join_error}"),
                &invocation,
                crate::workspace::audit::v2::TerminalState::Indeterminate {
                    reason: "dispatcher_join_failed".to_string(),
                },
            ));
        }
    };
    let Some(outcome) = outcomes.into_iter().next() else {
        return None;
    };

    match outcome.result {
        Ok(artifact) => {
            let model = project_model_for_tool(
                &name,
                &artifact,
                &output_budget,
                &FoldPolicy::default(),
            );
            let mut result = crate::workspace::ToolOutputPayload::ok(model.text.clone());
            if let qaqh_tool_core::v2::ToolArtifact::ImageArtifact {
                mime,
                image: qaqh_tool_core::v2::ContentRef2::Inline { text },
                ..
            } = &artifact
            {
                result = result.with_image(mime.clone(), text.clone());
            }
            if let qaqh_tool_core::v2::ToolArtifact::FileMutation {
                diff: qaqh_tool_core::v2::ContentRef2::Inline { text },
                ..
            } = &artifact
            {
                result = result.with_diff(text.clone());
            }
            let code_delta = match &artifact {
                qaqh_tool_core::v2::ToolArtifact::FileMutation {
                    path,
                    op,
                    lines_added,
                    lines_removed,
                    ..
                } if *op != qaqh_tool_core::v2::artifact::FileOp::Preview => {
                    let timestamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    Some(crate::code_delta::CodeDeltaRecord {
                        timestamp,
                        lines_added: *lines_added as usize,
                        lines_removed: *lines_removed as usize,
                        files_created: usize::from(
                            *op == qaqh_tool_core::v2::artifact::FileOp::Created,
                        ),
                        files_deleted: usize::from(
                            *op == qaqh_tool_core::v2::artifact::FileOp::Deleted,
                        ),
                        file: Some(path.clone()),
                    })
                }
                _ => None,
            };
            let outcome_state = match &artifact {
                qaqh_tool_core::v2::ToolArtifact::ExecOutput {
                    yielded: true,
                    exec_session_id: Some(id),
                    ..
                } => Some(qaqh_tool_core::ToolCallOutcome::Yielded {
                    exec_session_id: qaqh_tool_core::ExecSessionId::new(id.clone()),
                }),
                _ => Some(qaqh_tool_core::ToolCallOutcome::Completed),
            };
            let effects = match &artifact {
                qaqh_tool_core::v2::ToolArtifact::SubagentOp {
                    op: qaqh_tool_core::v2::artifact::SubagentOpKind::Spawned,
                    session_id,
                    name,
                    task_text: Some(task_text),
                    ..
                } => vec![crate::workspace::ToolEffect::SubagentSpawned {
                    child_session_id: session_id.clone(),
                    name: name.clone().unwrap_or_else(|| "subagent".to_string()),
                    task_text: task_text.clone(),
                }],
                _ => Vec::new(),
            };
            let facts = qaqh_tool_core::v2::project_audit(&artifact);
            let elapsed_ms = started.elapsed().as_millis() as u64;

            let append = if high_risk {
                audit_high_risk_result(
                    &invocation,
                    &facts,
                    elapsed_ms,
                    pre_bind_level,
                    is_autonomous_sandbox,
                    grant.as_str(),
                    audit_objects(true),
                    &causal,
                )
            } else {
                audit_dispatch_success(
                    &invocation,
                    started,
                    pre_bind_level,
                    is_autonomous_sandbox,
                    &facts,
                    &causal,
                )
            };
            if let Err(error) = append {
                log::error!("audit: append failed for {name}: {error}");
                if high_risk {
                    let reason =
                        format!("result audit barrier failed after handler execution: {error}");
                    let entry = quarantine_entry(
                        &invocation,
                        &reason,
                        elapsed_ms,
                        pre_bind_level,
                        is_autonomous_sandbox,
                        &causal,
                    );
                    if let Err(quarantine_error) = crate::workspace::audit::quarantine(&entry, &reason) {
                        log::error!(
                            "audit: quarantine sink failed for {name} after result barrier failure: {quarantine_error}"
                        );
                    }
                    return Some(failure(
                        &name,
                        crate::workspace::WorkspaceToolError::AuditQuarantined { message: reason },
                    ));
                }
            }
            Some(ToolExecResult {
                content: model.text.clone(),
                success: true,
                result,
                code_delta,
                effects,
                outcome: outcome_state,

                view: Some(project_v3_view(&artifact)),
                failure: None,
                failure_v2: None,
            })
        }
        Err(failure_v2) => {

            let model_text = qaqh_tool_core::v2::project_model_failure(&failure_v2).model_text();
            let audit_reason = match &failure_v2.recovery_hint {
                Some(hint) if !hint.is_empty() => {
                    format!("{}\nHint: {hint}", failure_v2.audit_text())
                }
                _ => failure_v2.audit_text(),
            };
            let invocation = invocation.clone();
            let terminal = match failure_v2.stage {
                qaqh_tool_core::v2::ErrorStage::Cancelled => {
                    crate::workspace::audit::v2::TerminalState::Cancelled
                }
                _ => crate::workspace::audit::v2::TerminalState::Failed {
                    stage: format!("{:?}", failure_v2.stage),
                    code: failure_v2.code.as_str().to_string(),
                },
            };
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let append = audit_dispatch_terminal(
                &invocation,
                started,
                failure_v2.code.as_str(),
                &audit_reason,
                pre_bind_level,
                is_autonomous_sandbox,
                terminal,
                &causal,
            );
            if let Err(error) = append {
                log::error!("audit: append failed for {name}: {error}");
                if high_risk {
                    let reason =
                        format!("result audit barrier failed after handler execution: {error}");
                    let entry = quarantine_entry(
                        &invocation,
                        &reason,
                        elapsed_ms,
                        pre_bind_level,
                        is_autonomous_sandbox,
                        &causal,
                    );
                    if let Err(quarantine_error) = crate::workspace::audit::quarantine(&entry, &reason) {
                        log::error!(
                            "audit: quarantine sink failed for {name} after result barrier failure: {quarantine_error}"
                        );
                    }
                    return Some(failure(
                        &name,
                        crate::workspace::WorkspaceToolError::AuditQuarantined { message: reason },
                    ));
                }
            }
            Some(ToolExecResult {
                content: model_text.clone(),
                success: false,
                result: crate::workspace::ToolOutputPayload::error_with(
                    failure_v2.code.as_str(),
                    model_text,
                    failure_v2.retryable,
                    failure_v2.recovery_hint.clone(),
                ),
                code_delta: None,
                effects: Vec::new(),
                outcome: None,
                view: None,

                failure: Some(project_v3_failure(&failure_v2)),
                failure_v2: Some(failure_v2),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::sync::{Arc, Mutex};

    use qaqh_tool_core::v2::{
        AsyncTool, BoxToolFuture, ErasedAsyncTool, ResourceScope, ToolArtifact, ToolDomain,
        ToolSpec,
    };
    use qaqh_tool_core::tool_api::{
        Concurrency, OutputBudget, ToolCapabilities, ToolName,
    };

    fn ctx(session_id: &str, workspace_root: std::path::PathBuf) -> ToolCallContext {
        ToolCallContext {
            call_id: "c-test".to_owned(),
            session_id: session_id.to_owned(),
            workspace_root,
            permission_level: PermissionLevel::SkipPermissions,
            sandbox: SandboxMode::Main,
            sandbox_spec: crate::workspace::tool_api::SandboxSpec::for_permission(
                std::path::PathBuf::from("."),
                PermissionLevel::SkipPermissions,
                true,
            ),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation: CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: ToolCallSource::Model,
        }
    }

    fn fake_tool(
        name: &'static str,
        category: qaqh_tool_core::permission::ToolCategory,
    ) -> ErasedAsyncTool {
        #[derive(serde::Deserialize, schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct FakeArgs {
            #[serde(default)]
            _path: Option<String>,
        }
        struct Fake {
            name: &'static str,
            category: qaqh_tool_core::permission::ToolCategory,
        }
        impl AsyncTool for Fake {
            type Args = FakeArgs;
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: ToolName::new(self.name).expect("static tool name"),
                    domain: ToolDomain::ControlPlane,
                    description: format!("fake tool {}", self.name),
                    category: self.category,
                    risk: qaqh_tool_core::ToolRisk::ReadOnly,
                    capabilities: ToolCapabilities {
                        concurrency: Concurrency::Parallel,
                        streaming: false,
                        cancel_grace: Duration::from_secs(1),
                        idempotent: true,
                        workspace_bound: false,
                        interactive: false,
                        image_output: false,
                    },
                    output_budget: OutputBudget::default(),
                    default_timeout: Duration::from_secs(10),
                }
            }
            fn resources(&self, _args: &Self::Args) -> ResourceScope {
                ResourceScope::None
            }
            fn run(
                &self,
                _ctx: Arc<ToolCallContext>,
                _args: Self::Args,
            ) -> BoxToolFuture {
                Box::pin(std::future::ready(Ok(ToolArtifact::ControlAck {
                    tool: self.name.to_owned(),
                    message: "fake-ok".to_owned(),
                })))
            }
        }
        ErasedAsyncTool::erase(Fake { name, category })
    }

    fn mgr_with(
        tools: Vec<ErasedAsyncTool>,
    ) -> Arc<Mutex<crate::workspace::ToolManager>> {
        let mut mgr = crate::workspace::ToolManager::new();
        let registry = qaqh_tool_core::v2::NativeToolRegistry::build(tools)
            .expect("fake registry must build");
        mgr.install_native_registry(registry);
        Arc::new(Mutex::new(mgr))
    }

    fn invocation_for(
        session: &str,
        call_id: &str,
        name: &str,
        args: serde_json::Value,
        workspace: &std::path::Path,
    ) -> AuthorizedToolCall {
        let category = match name {
            "write_tool" | "exec_tool" => crate::workspace::permission::ToolCategory::Write,
            _ => crate::workspace::permission::ToolCategory::Read,
        };
        match admit(
            ToolInvocation {
                session_id: session.to_owned(),
                call_id: call_id.to_owned(),
                tool_name: name.to_owned(),
                args,
                category,
            },
            3,
            &crate::workspace::permission::resolve_target_path(workspace.to_path_buf()),
            &HashSet::new(),
        ) {
            Admission::Authorized(call) => call,
            _other => panic!("test admission must authorize (got a non-authorized admission)"),
        }
    }

    #[tokio::test]
    async fn unknown_tool_returns_none() {
        let manager = mgr_with(vec![fake_tool("known_tool", crate::workspace::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-unknown");
        let call = invocation_for("s1", "c1", "ghost", serde_json::json!({}), &ws);

        let result = dispatch_authorized_v2(call, ctx("s1", ws), &manager).await;
        assert!(result.is_none(), "unknown registry tool must return None");
    }

    #[tokio::test]
    async fn session_mismatch_rejected() {
        let manager = mgr_with(vec![fake_tool("read_tool", crate::workspace::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-session");
        let call = invocation_for("s1", "c1", "read_tool", serde_json::json!({}), &ws);
        let result = dispatch_authorized_v2(call, ctx("s2", ws), &manager)
            .await
            .expect("mismatch is a terminal Some");
        assert!(!result.success);
        assert!(result.content.contains("session mismatch"));
        assert!(result.outcome.is_none());
    }

    #[tokio::test]
    async fn workspace_change_after_authorization_is_rejected() {
        let manager = mgr_with(vec![fake_tool("read_tool", crate::workspace::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-ws-a");
        let other = std::env::temp_dir().join("qaqh-exec-ws-b");
        let call = invocation_for("s1", "c1", "read_tool", serde_json::json!({}), &ws);
        let result = dispatch_authorized_v2(call, ctx("s1", other), &manager)
            .await
            .expect("mismatch is a terminal Some");
        assert!(!result.success);
        assert!(result.content.contains("workspace mismatch"));
    }

    #[tokio::test]
    async fn resource_mismatch_rejected() {
        let manager = mgr_with(vec![fake_tool("read_tool", crate::workspace::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-res");

        let auth = invocation_for(
            "s1",
            "c1",
            "read_tool",
            serde_json::json!({ "path": "a.txt" }),
            &ws,
        );
        let (invocation, resources, workspace, grant) = auth.into_parts();
        let forged = AuthorizedToolCall::new(
            ToolInvocation {
                session_id: invocation.session_id,
                call_id: invocation.call_id,
                tool_name: invocation.tool_name,
                args: serde_json::json!({ "path": "b.txt" }),
                category: invocation.category,
            },
            resources,
            workspace,
            grant,
        );
        let result = dispatch_authorized_v2(forged, ctx("s1", ws), &manager)
            .await
            .expect("mismatch is a terminal Some");
        assert!(!result.success);
        assert!(result.content.contains("resource mismatch"));
    }

    #[tokio::test]
    async fn explicit_cancellation_is_checked_before_dispatch() {
        let manager = mgr_with(vec![fake_tool("read_tool", crate::workspace::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-cancel");
        let call = invocation_for("s1", "c1", "read_tool", serde_json::json!({}), &ws);
        let context = ctx("s1", ws);
        context.cancellation.cancel();
        let result = dispatch_authorized_v2(call, context, &manager)
            .await
            .expect("cancel is a terminal Some");
        assert!(!result.success);
        assert!(result.content.contains("cancelled before dispatch"));
    }

    #[tokio::test]
    async fn read_only_tool_executes_and_reports_terminal_outcome() {
        let manager = mgr_with(vec![fake_tool("read_tool", crate::workspace::permission::ToolCategory::Read)]);
        let ws = std::env::temp_dir().join("qaqh-exec-ok");
        let call = invocation_for("s1", "c1", "read_tool", serde_json::json!({}), &ws);
        let result = dispatch_authorized_v2(call, ctx("s1", ws), &manager)
            .await
            .expect("happy path");
        assert!(result.success, "content: {}", result.content);

        assert!(result.content.contains("fake-ok"), "content: {}", result.content);
        assert_eq!(
            result.outcome,
            Some(qaqh_tool_core::ToolCallOutcome::Completed)
        );
    }

    #[tokio::test]
    async fn high_risk_tool_passes_intent_barrier_and_executes() {

        let manager =
            mgr_with(vec![fake_tool("write_tool", crate::workspace::permission::ToolCategory::Write)]);
        let ws = std::env::temp_dir().join("qaqh-exec-highrisk");
        let call = invocation_for("s1", "c1", "write_tool", serde_json::json!({}), &ws);
        let result = dispatch_authorized_v2(call, ctx("s1", ws), &manager)
            .await
            .expect("high-risk happy path");
        assert!(result.success, "content: {}", result.content);
    }

    #[tokio::test]
    async fn high_risk_tool_is_blocked_while_quarantined() {

        let manager =
            mgr_with(vec![fake_tool("write_tool", crate::workspace::permission::ToolCategory::Write)]);
        let ws = std::env::temp_dir().join("qaqh-exec-quarantine");
        let call = invocation_for("s1", "c1", "write_tool", serde_json::json!({}), &ws);

        let audit_root = crate::workspace::audit::audit_dir();
        std::fs::create_dir_all(&audit_root).expect("audit root");
        let marker = audit_root.join(crate::workspace::audit::QUARANTINE_FILE);
        std::fs::write(&marker, r#"{"schema":"qaqh.audit/quarantine/v1"}"#).expect("marker");
        let result = dispatch_authorized_v2(call, ctx("s1", ws), &manager).await;
        let _ = std::fs::remove_file(&marker);
        let result = result.expect("quarantine block is a terminal Some");
        assert!(!result.success);
        assert!(
            result
                .result
                .error
                .as_ref()
                .expect("quarantine error")
                .code
                .starts_with("audit_quarantined"),
            "error: {:?}",
            result.result.error
        );
    }

    fn custom_tool(
        name: &'static str,
        category: qaqh_tool_core::permission::ToolCategory,
        artifact_fn: impl Fn() -> Result<ToolArtifact, qaqh_tool_core::v2::ToolFailure>
            + Send
            + Sync
            + 'static,
    ) -> ErasedAsyncTool {
        #[derive(serde::Deserialize, schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct DynArgs {
            #[serde(default)]
            server: Option<String>,
            #[serde(default)]
            tool: Option<String>,
        }
        struct DynTool<F> {
            name: &'static str,
            category: qaqh_tool_core::permission::ToolCategory,
            artifact_fn: F,
        }
        impl<F> AsyncTool for DynTool<F>
        where
            F: Fn() -> Result<ToolArtifact, qaqh_tool_core::v2::ToolFailure>
                + Send
                + Sync
                + 'static,
        {
            type Args = DynArgs;
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: ToolName::new(self.name).expect("static tool name"),
                    domain: ToolDomain::ControlPlane,
                    description: format!("dyn tool {}", self.name),
                    category: self.category,
                    risk: qaqh_tool_core::ToolRisk::ReadOnly,
                    capabilities: ToolCapabilities {
                        concurrency: Concurrency::Parallel,
                        streaming: false,
                        cancel_grace: Duration::from_secs(1),
                        idempotent: true,
                        workspace_bound: false,
                        interactive: false,
                        image_output: false,
                    },
                    output_budget: OutputBudget::default(),
                    default_timeout: Duration::from_secs(10),
                }
            }
            fn resources(&self, _args: &Self::Args) -> ResourceScope {
                ResourceScope::None
            }
            fn run(
                &self,
                _ctx: Arc<ToolCallContext>,
                _args: Self::Args,
            ) -> BoxToolFuture {
                let res = (self.artifact_fn)();
                Box::pin(std::future::ready(res))
            }
        }
        ErasedAsyncTool::erase(DynTool {
            name,
            category,
            artifact_fn,
        })
    }

    #[tokio::test]
    async fn failure_model_text_hides_internal_cause_and_preserves_error_code() {
        let manager = mgr_with(vec![custom_tool(
            "fail_tool",
            crate::workspace::permission::ToolCategory::Read,
            || {
                Err(qaqh_tool_core::v2::ToolFailure::new(
                    qaqh_tool_core::v2::ErrorStage::Execution,
                    qaqh_tool_core::v2::ToolErrorCode::new("permission_denied"),
                    qaqh_tool_core::v2::ErrorDetail::PolicyDenied {
                        reason: "policy blocked".to_string(),
                    },
                )
                .with_hint("ask user")
                .with_cause("SECRET_INTERNAL_STACK"))
            },
        )]);
        let ws = std::env::temp_dir().join("qaqh-exec-fail-model");
        let call = invocation_for("s1", "c1", "fail_tool", serde_json::json!({}), &ws);
        let result = dispatch_authorized_v2(call, ctx("s1", ws), &manager)
            .await
            .expect("terminal failure");
        assert!(!result.success);
        assert!(!result.content.contains("SECRET_INTERNAL_STACK"));
        assert!(result.content.contains("ask user"));
        let err = result.result.error.expect("error payload");
        assert_eq!(err.code, "permission_denied");
        assert!(!err.message.contains("SECRET_INTERNAL_STACK"));
    }

    #[tokio::test]
    async fn file_mutation_populates_code_delta_and_preview_does_not() {
        let manager = mgr_with(vec![
            custom_tool(
                "mut_real",
                crate::workspace::permission::ToolCategory::Read,
                || {
                    Ok(ToolArtifact::FileMutation {
                        path: "src/lib.rs".to_string(),
                        op: qaqh_tool_core::v2::artifact::FileOp::Created,
                        lines_added: 12,
                        lines_removed: 3,
                        diff: qaqh_tool_core::v2::ContentRef2::Inline {
                            text: "+abc".to_string(),
                        },
                        pending_id: None,
                    })
                },
            ),
            custom_tool(
                "mut_preview",
                crate::workspace::permission::ToolCategory::Read,
                || {
                    Ok(ToolArtifact::FileMutation {
                        path: "src/lib.rs".to_string(),
                        op: qaqh_tool_core::v2::artifact::FileOp::Preview,
                        lines_added: 12,
                        lines_removed: 3,
                        diff: qaqh_tool_core::v2::ContentRef2::Inline {
                            text: "+abc".to_string(),
                        },
                        pending_id: Some("p1".to_string()),
                    })
                },
            ),
        ]);
        let ws = std::env::temp_dir().join("qaqh-exec-delta");
        let real = dispatch_authorized_v2(
            invocation_for("s1", "c1", "mut_real", serde_json::json!({}), &ws),
            ctx("s1", ws.clone()),
            &manager,
        )
        .await
        .expect("real mutation");
        let delta = real.code_delta.expect("real mutation sets code_delta");
        assert_eq!(delta.lines_added, 12);
        assert_eq!(delta.lines_removed, 3);
        assert_eq!(delta.files_created, 1);
        assert_eq!(delta.files_deleted, 0);
        assert_eq!(delta.file.as_deref(), Some("src/lib.rs"));

        let preview = dispatch_authorized_v2(
            invocation_for("s1", "c2", "mut_preview", serde_json::json!({}), &ws),
            ctx("s1", ws),
            &manager,
        )
        .await
        .expect("preview mutation");
        assert!(preview.code_delta.is_none());
    }

    #[tokio::test]
    async fn exec_output_yielded_sets_yielded_outcome_and_spawned_sets_effect() {
        let manager = mgr_with(vec![
            custom_tool(
                "exec_yield",
                crate::workspace::permission::ToolCategory::Read,
                || {
                    Ok(ToolArtifact::ExecOutput {
                        exit_code: None,
                        output: qaqh_tool_core::v2::ContentRef2::Inline {
                            text: "running...".to_string(),
                        },
                        exec_session_id: Some("ex-42".to_string()),
                        yielded: true,
                        log_path: None,
                    })
                },
            ),
            custom_tool(
                "spawn_colleague",
                crate::workspace::permission::ToolCategory::Read,
                || {
                    Ok(ToolArtifact::SubagentOp {
                        op: qaqh_tool_core::v2::artifact::SubagentOpKind::Spawned,
                        session_id: "ses-child".to_string(),
                        name: Some("reviewer".to_string()),
                        summary: "spawned".to_string(),
                        task_text: Some("audit code".to_string()),
                    })
                },
            ),
        ]);
        let ws = std::env::temp_dir().join("qaqh-exec-outcomes");
        let exec_res = dispatch_authorized_v2(
            invocation_for("s1", "c1", "exec_yield", serde_json::json!({}), &ws),
            ctx("s1", ws.clone()),
            &manager,
        )
        .await
        .expect("exec yield");
        assert_eq!(
            exec_res.outcome,
            Some(qaqh_tool_core::ToolCallOutcome::Yielded {
                exec_session_id: qaqh_tool_core::ExecSessionId::new("ex-42"),
            })
        );

        let spawn_res = dispatch_authorized_v2(
            invocation_for("s1", "c2", "spawn_colleague", serde_json::json!({}), &ws),
            ctx("s1", ws),
            &manager,
        )
        .await
        .expect("spawn effect");
        assert_eq!(spawn_res.effects.len(), 1);
        match &spawn_res.effects[0] {
            crate::workspace::ToolEffect::SubagentSpawned {
                child_session_id,
                name,
                task_text,
            } => {
                assert_eq!(child_session_id, "ses-child");
                assert_eq!(name, "reviewer");
                assert_eq!(task_text, "audit code");
            }
        }
    }

    #[tokio::test]
    async fn causal_meta_and_batch_skipped_record_complete_fields() {
        let manager = mgr_with(vec![custom_tool(
            "mcp_call",
            crate::workspace::permission::ToolCategory::Read,
            || {
                Ok(ToolArtifact::External {
                    server: "files".to_string(),
                    tool: "grep".to_string(),
                    payload: qaqh_tool_core::v2::ContentRef2::Inline {
                        text: "hit".to_string(),
                    },
                    preview: "hit".to_string(),
                })
            },
        )]);
        let ws = std::env::temp_dir().join("qaqh-exec-causal");
        let seed = AuditCausalSeed {
            turn_id: Some("turn-9".to_string()),
            frozen_surface_hash: Some("surf-hash-1".to_string()),
            policy_hash: Some("pol-hash-2".to_string()),
        };
        let call_id = format!(
            "c-mcp-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let skip_id = format!("{call_id}-skip");
        let call = invocation_for(
            "s1",
            &call_id,
            "mcp_call",
            serde_json::json!({ "server": "files", "tool": "grep" }),
            &ws,
        );
        let res = dispatch_authorized_v2_with_causal(call, ctx("s1", ws.clone()), &manager, seed.clone())
            .await
            .expect("mcp_call ok");
        assert!(res.success);

        let skip_inv = ToolInvocation {
            session_id: "s1".to_string(),
            call_id: skip_id.clone(),
            tool_name: "read".to_string(),
            args: serde_json::json!({}),
            category: crate::workspace::permission::ToolCategory::Read,
        };
        audit_batch_skipped(&skip_inv, &call_id, Some(3), false, seed);

        let audit_path = crate::workspace::audit::audit_dir().join("v2.jsonl");
        let raw = std::fs::read_to_string(&audit_path).expect("v2 ledger exists");
        let records: Vec<crate::workspace::audit::v2::Record> = raw
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let mcp_rec = records
            .iter()
            .rfind(|r| r.actor.call_id == call_id)
            .expect("mcp record present");
        assert_eq!(mcp_rec.causal.turn_id.as_deref(), Some("turn-9"));
        assert_eq!(
            mcp_rec.causal.frozen_surface_hash.as_deref(),
            Some("surf-hash-1")
        );
        assert_eq!(mcp_rec.causal.policy_hash.as_deref(), Some("pol-hash-2"));
        assert_eq!(
            mcp_rec.causal.tool_origin,
            Some(crate::workspace::audit::v2::ToolOrigin::Mcp {
                server: "files".to_string(),
                tool: "grep".to_string(),
            })
        );
        assert_eq!(
            mcp_rec.causal.resources,
            vec![crate::workspace::audit::v2::ResourceAudit {
                op: "network".to_string(),
                key: "files/grep".to_string(),
                before_sha: None,
                after_sha: None,
            }]
        );

        let skip_rec = records
            .iter()
            .rfind(|r| r.actor.call_id == skip_id)
            .expect("skip record present");
        assert_eq!(
            skip_rec.causal.terminal,
            Some(crate::workspace::audit::v2::TerminalState::Skipped {
                cause_call_id: call_id,
            })
        );
        assert_eq!(skip_rec.causal.turn_id.as_deref(), Some("turn-9"));
    }
}
