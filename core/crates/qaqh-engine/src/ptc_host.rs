#![cfg_attr(not(test), forbid(unsafe_code))]

#[cfg(feature = "ptc")]
mod enabled {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use qaqh_protocol::{ImageRefView, PermissionRequestView, ToolArtifactView, TurnId};
    use qaqh_session::owner::ToolSettlement;
    use qaqh_tool_core::ToolImage;
    use qaqh_tool_core::v2::{
        ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure, project_model_failure,
        strip_description,
    };
    use qaqh_tools::ptc::{
        PtcEngine, PtcToolDecl, RunCodeArgs, RunFailureKind, RunOptions, RunOutcome, RunReport,
        SandboxLimits, ToolHost, render_ptc_sdk_instructions,
    };
    use qaqh_tools::workspace::tool_api::CancellationToken;
    use tokio::sync::{Mutex as AsyncMutex, Semaphore, watch};

    const MAX_PARALLEL_READS: u32 = 8;
    const MAX_REPORT_CHARS: usize = 16_000;

    use crate::session_loop::SessionLoop;
    use crate::tool_dispatch::{DispatchOutcome, base_settlement};
    use crate::tool_job::{GrantOffer, ToolAdmission, ToolRequest};
    use crate::tool_settlement::{cancelled_settlement, failed_settlement, run_metrics};

    pub(crate) struct SessionPtcHost {
        engine: AsyncMutex<Option<PtcEngine>>,
    }

    impl Default for SessionPtcHost {
        fn default() -> Self {
            Self {
                engine: AsyncMutex::new(None),
            }
        }
    }

    impl SessionPtcHost {
        async fn get_or_spawn(&self) -> PtcEngine {
            let mut guard = self.engine.lock().await;
            guard
                .get_or_insert_with(|| PtcEngine::spawn(SandboxLimits::default()))
                .clone()
        }
    }

    pub(crate) fn ptc_instructions(
        tool_mode: &str,
        manager: &qaqh_tools::workspace::ToolManager,
    ) -> Option<String> {
        if tool_mode != qaqh_tool_core::tool_mode::PTC {
            return None;
        }
        let decls: Vec<PtcToolDecl> = manager
            .ptc_tool_specs()
            .into_iter()
            .map(|(name, description, input_schema)| PtcToolDecl {
                name,
                description,
                input_schema,
            })
            .collect();
        if decls.is_empty() {
            return None;
        }
        Some(render_ptc_sdk_instructions(&decls))
    }

    struct PauseGuard(Arc<AtomicUsize>);

    impl Drop for PauseGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
        }
    }

    struct SessionPtcBridge {
        loop_: Arc<SessionLoop>,
        turn: TurnId,
        tool_names: Vec<String>,
        cancel_rx: watch::Receiver<bool>,
        cancel_flag: Arc<AtomicBool>,
        run_abort: Arc<AtomicBool>,
        pause_depth: Arc<AtomicUsize>,
        images: Arc<Mutex<Vec<ToolImage>>>,
        subcall_gate: Arc<Semaphore>,
    }

    impl SessionPtcBridge {
        async fn authorize_subcall(
            &self,
            sub_call_id: &str,
            tool: &str,
            args: &serde_json::Value,
            request: &ToolRequest,
            details: PermissionRequestView,
            offer: GrantOffer,
        ) -> Result<(), ToolFailure> {
            if let Some(hooks) = self.loop_.hooks_ref() {
                let cwd = self.loop_.current_cwd().to_string_lossy().to_string();
                if let Some(gate) = hooks.permission_gate(tool, args.clone(), &cwd).await {
                    match gate.decision {
                        Some(false) => {
                            let reason = gate
                                .denial_reason
                                .unwrap_or_else(|| "denied by hook".to_string());
                            return Err(ToolFailure::new(
                                ErrorStage::Permission,
                                ToolErrorCode::policy_denied(),
                                ErrorDetail::PolicyDenied { reason },
                            ));
                        }
                        Some(true) => {
                            let id = qaqh_protocol::InteractionId::new(format!(
                                "hook_{sub_call_id}"
                            ))
                            .expect("hook interaction id");
                            self.loop_
                                .port
                                .grant_approval(crate::tool_job::ToolApprovalGrant {
                                    interaction_id: id.as_str().to_string(),
                                    call_id: sub_call_id.to_string(),
                                    execution_id: request.execution_id.clone(),
                                    args_hash: crate::tool_job::WorkspaceToolPort::args_hash(
                                        &request.args,
                                    ),
                                    workspace_root: self.loop_.port.workspace_root(),
                                });
                            return Ok(());
                        }
                        None => {}
                    }
                }
            }

            let _pause = {
                self.pause_depth.fetch_add(1, Ordering::AcqRel);
                PauseGuard(Arc::clone(&self.pause_depth))
            };
            let (interaction_id, rx) = self
                .loop_
                .raise_ptc_permission(&self.turn, sub_call_id, &details, &offer)
                .await
                .map_err(|error| {
                    ToolFailure::new(
                        ErrorStage::Transport,
                        ToolErrorCode::io_fault(),
                        ErrorDetail::IoFault {
                            reason: error.to_string(),
                        },
                    )
                })?;

            let mut cancel_watch = self.cancel_rx.clone();
            let answer = tokio::select! {
                res = rx => res.ok(),
                _ = crate::interaction_ctrl::wait_for_turn_cancel(&mut cancel_watch) => None,
            };
            let answer = answer.map(|answer| crate::tool_job::effective_answer(&offer, answer));
            let answer = self
                .loop_
                .finish_permission(&self.turn, sub_call_id, &interaction_id, answer, &self.cancel_rx)
                .await
                .map_err(|error| {
                    ToolFailure::new(
                        ErrorStage::Transport,
                        ToolErrorCode::io_fault(),
                        ErrorDetail::IoFault {
                            reason: error.to_string(),
                        },
                    )
                })?;

            let Some((interaction_id, answer)) = answer else {
                let reason = if *self.cancel_rx.borrow() {
                    "cancelled during approval"
                } else {
                    "permission interaction failed"
                };
                return Err(ToolFailure::new(
                    ErrorStage::Permission,
                    ToolErrorCode::policy_denied(),
                    ErrorDetail::PolicyDenied {
                        reason: reason.to_string(),
                    },
                ));
            };

            if !answer.approved {
                self.loop_
                    .observe_permission_denied(tool, args, &self.turn, sub_call_id, "denied by user")
                    .await;
                return Err(ToolFailure::new(
                    ErrorStage::Permission,
                    ToolErrorCode::policy_denied(),
                    ErrorDetail::PolicyDenied {
                        reason: "denied by user".to_string(),
                    },
                ));
            }

            self.loop_
                .apply_approved_permission(&details, args, request, sub_call_id, answer, &interaction_id)
                .await;
            Ok(())
        }
    }

    impl ToolHost for SessionPtcBridge {
        fn tool_names(&self) -> Vec<String> {
            self.tool_names.clone()
        }

        fn call(
            &self,
            call_id: &str,
            tool: &str,
            args: serde_json::Value,
        ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value, ToolFailure>> + Send>> {
            let loop_ = Arc::clone(&self.loop_);
            let turn = self.turn.clone();
            let cancel_rx = self.cancel_rx.clone();
            let cancel_flag = Arc::clone(&self.cancel_flag);
            let run_abort = Arc::clone(&self.run_abort);
            let pause_depth = Arc::clone(&self.pause_depth);
            let images = Arc::clone(&self.images);
            let subcall_gate = Arc::clone(&self.subcall_gate);
            let tool_names = self.tool_names.clone();
            let sub_call_id = call_id.to_string();
            let tool = tool.to_string();
            Box::pin(async move {
                if cancel_flag.load(Ordering::Acquire) || *cancel_rx.borrow() {
                    return Err(ToolFailure::new(
                        ErrorStage::Execution,
                        ToolErrorCode::sandbox_blocked(),
                        ErrorDetail::SandboxBlocked {
                            reason: "cancelled".to_string(),
                        },
                    ));
                }
                if !loop_.port.is_ptc_wrapped(&tool) || !loop_.port.is_global_allowed(&tool) {
                    return Err(ToolFailure::new(
                        ErrorStage::Permission,
                        ToolErrorCode::policy_denied(),
                        ErrorDetail::PolicyDenied {
                            reason: format!("tool '{tool}' is not enabled in PTC mode"),
                        },
                    ));
                }
                let args = strip_description(&args);
                let args_bytes = serde_json::to_vec(&args).map_err(|error| {
                    ToolFailure::new(
                        ErrorStage::ArgsDecode,
                        ToolErrorCode::field_violation(),
                        ErrorDetail::FieldViolation {
                            field: "args".to_string(),
                            reason: error.to_string(),
                        },
                    )
                })?;
                let request = ToolRequest {
                    execution_id: ulid::Ulid::generate().to_string(),
                    call_id: sub_call_id.clone(),
                    turn_id: turn.as_str().to_string(),
                    tool_name: tool.clone(),
                    read_only: !loop_.port.is_writeish(&tool, &args),
                    args: args_bytes,
                };
                let permits_needed = if request.read_only {
                    1
                } else {
                    MAX_PARALLEL_READS
                };
                let mut cancel_watch = cancel_rx.clone();
                let _gate_permit = tokio::select! {
                    biased;
                    _ = crate::interaction_ctrl::wait_for_turn_cancel(&mut cancel_watch) => {
                        return Err(ToolFailure::new(
                            ErrorStage::Cancelled,
                            ToolErrorCode::cancelled(),
                            ErrorDetail::SandboxBlocked {
                                reason: "cancelled while waiting for subcall slot".to_string(),
                            },
                        ));
                    }
                    permit = Arc::clone(&subcall_gate).acquire_many_owned(permits_needed) => {
                        match permit {
                            Ok(permit) => permit,
                            Err(_) => {
                                return Err(ToolFailure::new(
                                    ErrorStage::Scheduler,
                                    ToolErrorCode::io_fault(),
                                    ErrorDetail::IoFault {
                                        reason: "subcall concurrency gate closed".to_string(),
                                    },
                                ));
                            }
                        }
                    }
                };
                match loop_.port.precheck(&request) {
                    ToolAdmission::Authorized => {}
                    ToolAdmission::Denied(reason) => {
                        loop_
                            .observe_permission_denied(&tool, &args, &turn, &sub_call_id, &reason)
                            .await;
                        return Err(ToolFailure::new(
                            ErrorStage::Permission,
                            ToolErrorCode::policy_denied(),
                            ErrorDetail::PolicyDenied { reason },
                        ));
                    }
                    ToolAdmission::ApprovalRequired { details, offer } => {
                        let helper = SessionPtcBridge {
                            loop_: Arc::clone(&loop_),
                            turn: turn.clone(),
                            tool_names,
                            cancel_rx: cancel_rx.clone(),
                            cancel_flag: Arc::clone(&cancel_flag),
                            run_abort: Arc::clone(&run_abort),
                            pause_depth,
                            images: Arc::clone(&images),
                            subcall_gate: Arc::clone(&subcall_gate),
                        };
                        helper
                            .authorize_subcall(
                                &sub_call_id,
                                &tool,
                                &args,
                                &request,
                                details,
                                offer,
                            )
                            .await?;
                    }
                }
                let cancellation = CancellationToken::new();
                if *cancel_rx.borrow() {
                    cancellation.cancel();
                }
                {
                    let mut rx = cancel_rx.clone();
                    let cancel = cancellation.clone();
                    let abort = Arc::clone(&run_abort);
                    crate::session_loop::spawn_task(async move {
                        loop {
                            tokio::select! {
                                changed = rx.changed() => {
                                    if changed.is_err() || *rx.borrow() {
                                        break;
                                    }
                                }
                                _ = tokio::time::sleep(Duration::from_millis(20)) => {
                                    if abort.load(Ordering::Acquire) {
                                        break;
                                    }
                                }
                            }
                        }
                        cancel.cancel();
                    });
                }
                match loop_.port.execute(&request, cancellation).await {
                    Ok(output) => {
                        if !output.images.is_empty() {
                            images
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .extend(output.images);
                        }
                        Ok(serde_json::from_str::<serde_json::Value>(&output.text)
                            .unwrap_or(serde_json::Value::String(output.text)))
                    }
                    Err(failure) => Err(map_port_failure(failure)),
                }
            })
        }
    }

    fn map_port_failure(failure: crate::tool_job::ToolFailure) -> ToolFailure {
        match failure {
            crate::tool_job::ToolFailure::Denied(reason) => ToolFailure::new(
                ErrorStage::Permission,
                ToolErrorCode::policy_denied(),
                ErrorDetail::PolicyDenied { reason },
            ),
            crate::tool_job::ToolFailure::TerminalError {
                structured: Some(v2),
                ..
            } => v2,
            crate::tool_job::ToolFailure::NotStarted(reason) => {
                if reason.starts_with("cancelled") {
                    ToolFailure::new(
                        ErrorStage::Cancelled,
                        ToolErrorCode::cancelled(),
                        ErrorDetail::SandboxBlocked { reason },
                    )
                } else if reason.starts_with("invalid tool JSON")
                    || reason.starts_with("tool arguments exceed")
                {
                    ToolFailure::new(
                        ErrorStage::ArgsDecode,
                        ToolErrorCode::field_violation(),
                        ErrorDetail::FieldViolation {
                            field: "args".to_string(),
                            reason,
                        },
                    )
                } else if reason.starts_with("unknown tool:") || reason.contains("Unknown tool:") {
                    ToolFailure::new(
                        ErrorStage::Registry,
                        ToolErrorCode::field_violation(),
                        ErrorDetail::FieldViolation {
                            field: "tool".to_string(),
                            reason,
                        },
                    )
                } else {
                    ToolFailure::new(
                        ErrorStage::Execution,
                        ToolErrorCode::io_fault(),
                        ErrorDetail::IoFault { reason },
                    )
                }
            }
            crate::tool_job::ToolFailure::TerminalError {
                message: reason,
                structured: None,
            }
            | crate::tool_job::ToolFailure::AfterStart(reason) => ToolFailure::new(
                ErrorStage::Execution,
                ToolErrorCode::io_fault(),
                ErrorDetail::IoFault { reason },
            ),
        }
    }

    fn truncate_report(text: String) -> String {
        let total = text.chars().count();
        if total <= MAX_REPORT_CHARS {
            return text;
        }
        let omitted = total - MAX_REPORT_CHARS;
        let head: String = text.chars().take(MAX_REPORT_CHARS).collect();
        format!(
            "{head}\n[report_truncated: {omitted} chars omitted; return smaller slices or filter inside run_code]"
        )
    }

    pub(crate) fn format_report(report: &RunReport) -> (bool, String) {
        let mut lines = Vec::new();
        let mut has_return_value = false;
        let ok = match &report.outcome {
            RunOutcome::Completed { value, state_reset } => {
                match value {
                    Some(v) => {
                        has_return_value = true;
                        lines.push(
                            serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string()),
                        );
                    }
                    None if report.console.is_empty() && report.subcalls.is_empty() => {
                        lines.push("(ok)".to_string());
                    }
                    None if report.console.is_empty() => {
                        lines.push(
                            "(ok — no return value and no output; did you forget to return?)"
                                .to_string(),
                        );
                    }
                    None => {}
                }
                if *state_reset {
                    lines.push("[state_reset: true]".to_string());
                    if let Some(summary) = report.state_summary.as_deref() {
                        lines.push(format!("state: {summary}"));
                    }
                }
                true
            }
            RunOutcome::Failed {
                kind,
                message,
                tool_error,
                state_reset,
            } => {
                let kind_str = match kind {
                    RunFailureKind::ToolErrorUnhandled => "tool_error_unhandled",
                    RunFailureKind::JsException => "js_exception",
                    RunFailureKind::Timeout => "timeout",
                    RunFailureKind::Cancelled => "cancelled",
                    RunFailureKind::OutOfMemory => "out_of_memory",
                    RunFailureKind::SubcallLimitExceeded => "subcall_limit_exceeded",
                };
                lines.push(format!("[run_code failed: {kind_str}] {message}"));
                if let Some(te) = tool_error {
                    let mut parts = Vec::new();
                    if let Some(tool) = te.tool.as_deref() {
                        parts.push(format!("tool={tool}"));
                    }
                    if let Some(stage) = te.stage.as_deref() {
                        parts.push(format!("stage={stage}"));
                    }
                    if let Some(code) = te.code.as_deref() {
                        parts.push(format!("code={code}"));
                    }
                    if let Some(retryable) = te.retryable {
                        parts.push(format!("retryable={retryable}"));
                    }
                    if let Some(detail) = te.detail.as_ref() {
                        parts.push(format!("detail={detail}"));
                    }
                    if let Some(hint) = te.hint.as_deref().filter(|h| !h.is_empty()) {
                        parts.push(format!("hint={hint}"));
                    }
                    if !parts.is_empty() {
                        lines.push(format!("tool_error: {}", parts.join(" ")));
                    }
                }
                if matches!(kind, RunFailureKind::JsException | RunFailureKind::ToolErrorUnhandled)
                    && !*state_reset
                {
                    lines.push(
                        "state was NOT reset. After a failed run, ANY key may be partially modified."
                            .to_string(),
                    );
                    if report.state_dirty_keys.is_empty() {
                        lines.push(
                            "No top-level keys were reassigned/deleted this run (nested mutations are not tracked)."
                                .to_string(),
                        );
                    } else {
                        lines.push(format!(
                            "Top-level keys reassigned/deleted this run (clue only, not a clean guarantee): {}",
                            report.state_dirty_keys.join(", ")
                        ));
                    }
                    lines.push(
                        "Call run_code with reset=true if you cannot trust the current state."
                            .to_string(),
                    );
                    if let Some(summary) = report.state_summary.as_deref() {
                        lines.push(format!("state: {summary}"));
                    }
                }
                if *state_reset {
                    lines.push("[state_reset: true]".to_string());
                }
                false
            }
        };
        if !report.console.is_empty() {
            if has_return_value || !ok {
                lines.push(format!("\n--- console ---\n{}", report.console.join("\n")));
            } else {
                lines.push(report.console.join("\n"));
            }
        }
        if report.console_truncated {
            lines.push(
                "[console_truncated: true — program continued normally; read current state rather than repeating completed actions]"
                    .to_string(),
            );
        }
        let elapsed_ms = report.elapsed.as_millis();
        if report.subcalls.is_empty() {
            lines.push(format!("[elapsed: {elapsed_ms}ms]"));
        } else if report.subcalls.iter().all(|sub| sub.ok) {
            lines.push(format!(
                "[subcalls: {} ok · {elapsed_ms}ms]",
                report.subcalls.len()
            ));
        } else {
            let ok_count = report.subcalls.iter().filter(|sub| sub.ok).count();
            let failed_lines: Vec<String> = report
                .subcalls
                .iter()
                .filter(|sub| !sub.ok)
                .map(|sub| match (&sub.failure_code, &sub.failure_summary) {
                    (Some(code), Some(summary)) => {
                        format!("{} · {} · failed({code}: {summary})", sub.call_id, sub.tool)
                    }
                    (Some(code), None) => {
                        format!("{} · {} · failed({code})", sub.call_id, sub.tool)
                    }
                    _ => format!("{} · {} · failed(error)", sub.call_id, sub.tool),
                })
                .collect();
            lines.push(format!(
                "[subcalls: {ok_count} ok, {} failed · {elapsed_ms}ms]\n{}",
                failed_lines.len(),
                failed_lines.join("\n")
            ));
        }
        (ok, truncate_report(lines.join("\n")))
    }

    fn store_images(session_id: &str, raw: Vec<ToolImage>) -> Vec<ImageRefView> {
        let mut out = Vec::with_capacity(raw.len());
        for image in raw {
            if let Ok(sha256) = qaqh_config_schema::image_store::store_image_b64(&image.data, &image.mime_type)
                && let Ok(hash) = qaqh_protocol::ContentHash::from_hex(&sha256)
            {
                out.push(ImageRefView {
                    hash,
                    len: image.data.len() as u64,
                    mime_type: image.mime_type,
                });
            } else {
                log::error!("[ptc] {session_id} image externalize failed");
            }
        }
        out
    }

    pub(crate) async fn execute_run_code(
        loop_: &SessionLoop,
        turn: &TurnId,
        call_id: &str,
        input: &serde_json::Value,
        args_json: Option<String>,
        cancel_rx: &watch::Receiver<bool>,
    ) -> DispatchOutcome {
        let Some(strong_loop) = loop_.weak_ref() else {
            return DispatchOutcome::Settled(false, "session loop unavailable".to_string(), Vec::new());
        };
        let run = loop_
            .lifecycle
            .started(call_id, qaqh_tool_core::PTC_TOOL_NAME, args_json.clone());
        let clean = strip_description(input);
        let parsed: RunCodeArgs = match serde_json::from_value(clean) {
            Ok(args) => args,
            Err(error) => {
                let reason = format!("invalid run_code arguments: {error}");
                let mut settlement = failed_settlement(
                    "args_decode",
                    &reason,
                    Some(reason.clone()),
                    Some(run_metrics(&run)),
                );
                settlement.args_json = args_json;
                loop_.lifecycle.finished(run, settlement);
                return DispatchOutcome::Settled(false, reason, Vec::new());
            }
        };
        let timeout_ms = parsed.timeout_ms.unwrap_or(30_000).clamp(500, 120_000);
        let tool_names: Vec<String> = loop_
            .port
            .ptc_wrapped_names()
            .into_iter()
            .filter(|name| loop_.port.is_global_allowed(name))
            .collect();
        let pause_depth = Arc::new(AtomicUsize::new(0));
        let cancel_flag = Arc::new(AtomicBool::new(*cancel_rx.borrow()));
        {
            let mut rx = cancel_rx.clone();
            let flag = Arc::clone(&cancel_flag);
            crate::session_loop::spawn_task(async move {
                while !*rx.borrow() {
                    if rx.changed().await.is_err() {
                        return;
                    }
                }
                flag.store(true, Ordering::Release);
            });
        }
        let images = Arc::new(Mutex::new(Vec::new()));
        let subcall_gate = Arc::new(Semaphore::new(MAX_PARALLEL_READS as usize));
        let run_abort = Arc::new(AtomicBool::new(false));
        let bridge = Arc::new(SessionPtcBridge {
            loop_: Arc::clone(&strong_loop),
            turn: turn.clone(),
            tool_names,
            cancel_rx: cancel_rx.clone(),
            cancel_flag: Arc::clone(&cancel_flag),
            run_abort: Arc::clone(&run_abort),
            pause_depth: Arc::clone(&pause_depth),
            images: Arc::clone(&images),
            subcall_gate,
        });
        let engine = loop_.ptc_host.get_or_spawn().await;
        let report_res = engine
            .run(
                parsed.code,
                bridge,
                RunOptions {
                    timeout: Duration::from_millis(timeout_ms),
                    reset_state: parsed.reset.unwrap_or(false),
                    parent_call_id: call_id.to_string(),
                    pause_depth: Some(pause_depth),
                    cancel: Some(Arc::clone(&cancel_flag)),
                    max_subcalls: None,
                    run_abort: Some(Arc::clone(&run_abort)),
                },
            )
            .await;
        if *cancel_rx.borrow() {
            let mut settlement = cancelled_settlement("cancelled");
            settlement.args_json = args_json;
            settlement.metrics = Some(run_metrics(&run));
            loop_.lifecycle.finished(run, settlement);
            return DispatchOutcome::Settled(false, "cancelled".to_string(), Vec::new());
        }
        let raw_images = std::mem::take(&mut *images.lock().unwrap_or_else(|e| e.into_inner()));
        let image_views = store_images(loop_.session_id(), raw_images);
        let (ok, text) = match report_res {
            Err(failure) => {
                let model = project_model_failure(&failure);
                (false, model.model_text())
            }
            Ok(report) => format_report(&report),
        };
        let mut settlement: ToolSettlement = if ok {
            let mut base = base_settlement(call_id, qaqh_tool_core::PTC_TOOL_NAME, "succeeded");
            base.output_text = Some(text.clone());
            base.metrics = Some(run_metrics(&run));
            base.view = Some(ToolArtifactView::ControlAck {
                tool: qaqh_tool_core::PTC_TOOL_NAME.to_string(),
                message: text.chars().take(512).collect(),
            });
            base
        } else {
            failed_settlement(
                "run_code_failed",
                &text,
                Some(text.clone()),
                Some(run_metrics(&run)),
            )
        };
        settlement.args_json = args_json;
        loop_.lifecycle.finished(run, settlement);
        DispatchOutcome::Settled(ok, text, image_views)
    }
}

#[cfg(not(feature = "ptc"))]
mod enabled {
    use qaqh_protocol::TurnId;
    use tokio::sync::watch;

    use crate::session_loop::SessionLoop;
    use crate::tool_dispatch::DispatchOutcome;

    #[derive(Default)]
    pub(crate) struct SessionPtcHost;

    pub(crate) fn ptc_instructions(
        _tool_mode: &str,
        _manager: &qaqh_tools::workspace::ToolManager,
    ) -> Option<String> {
        None
    }

    pub(crate) async fn execute_run_code(
        _loop_: &SessionLoop,
        _turn: &TurnId,
        _call_id: &str,
        _input: &serde_json::Value,
        _args_json: Option<String>,
        _cancel_rx: &watch::Receiver<bool>,
    ) -> DispatchOutcome {
        DispatchOutcome::Settled(
            false,
            "PTC mode is not enabled in this build".to_string(),
            Vec::new(),
        )
    }
}

pub(crate) use enabled::{SessionPtcHost, execute_run_code, ptc_instructions};
#[cfg(all(test, feature = "ptc"))]
pub(crate) use enabled::format_report;
