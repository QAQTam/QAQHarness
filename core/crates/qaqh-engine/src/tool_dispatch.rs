#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_protocol::{InteractionId, PermissionGrantScope, ToolCallId, TurnId};
use qaqh_protocol::{ImageRefView, PermissionRequestView, ToolArtifactView};
use qaqh_session::owner::ToolSettlement;
use tokio::sync::watch;

use crate::session_loop::{LoopError, SessionLoop};
use crate::tool_job::{
    GrantOffer, ToolAdmission, ToolApprovalGrant, ToolFailure, ToolRequest, effective_answer,
};

pub(crate) fn failure_message(failure: &ToolFailure) -> String {
    match failure {
        ToolFailure::Denied(reason)
        | ToolFailure::NotStarted(reason)
        | ToolFailure::AfterStart(reason) => reason.clone(),
        ToolFailure::TerminalError { message, .. } => message.clone(),
    }
}

pub(crate) fn base_settlement(call_id: &str, tool_name: &str, status: &'static str) -> ToolSettlement {
    ToolSettlement {
        call_id: call_id.to_string(),
        tool_name: tool_name.to_string(),
        args_json: None,
        status,
        output_text: None,
        output_truncated: false,
        diff_text: None,
        metrics: None,
        code_delta: None,
        effects: Vec::new(),
        view: None,
        failure: None,
        exec_session_id: None,
        interaction_id: None,
    }
}

pub(crate) fn settle_failed(
    this: &SessionLoop,
    call_id: &str,
    tool_name: &str,
    args_json: Option<String>,
    code: &str,
    message: &str,
) {
    let mut settlement = base_settlement(call_id, tool_name, "failed");
    settlement.failure = Some(crate::tool_settlement::v3_failure(
        qaqh_tool_core::v2::ErrorStage::Execution,
        code,
        &message.chars().take(512).collect::<String>(),
    ));
    this.lifecycle.settled(call_id, tool_name, args_json, settlement);
}

pub(crate) fn settle_finished_text(this: &SessionLoop, call_id: &str, tool_name: &str, text: &str) {
    let mut settlement = base_settlement(call_id, tool_name, "succeeded");
    settlement.output_text = Some(text.to_string());
    settlement.view = Some(ToolArtifactView::ControlAck {
        tool: tool_name.to_string(),
        message: text.chars().take(512).collect::<String>(),
    });
    this.lifecycle.settled(call_id, tool_name, None, settlement);
}

pub(crate) fn settle_cancelled(
    this: &SessionLoop,
    call_id: &str,
    tool_name: &str,
    args_json: Option<String>,
    _reason: qaqh_tool_core::ToolCancellationReason,
) {
    let settlement = base_settlement(call_id, tool_name, "cancelled");
    this.lifecycle.settled(call_id, tool_name, args_json, settlement);
}

pub(crate) enum DispatchOutcome {
    Settled(bool, String, Vec<ImageRefView>),
    Suspended(SuspendedTool),
    Failed(LoopError),
}

pub(crate) struct SuspendedTool {
    pub turn: TurnId,
    pub interaction_id: InteractionId,
    pub call_id: ToolCallId,
    pub tool_name: String,
    pub input: serde_json::Value,
    pub args_json: Option<String>,
    pub kind: SuspendKind,
    pub receiver: Option<crate::interaction_ctrl::SuspendReceiver>,
}

pub(crate) enum SuspendKind {
    Ask,
    Permission {
        request: ToolRequest,
        details: PermissionRequestView,
        offer: GrantOffer,
    },
}

impl SessionLoop {
    async fn dispatch_control_plane(
        &self,
        tool_name: &str,
        turn: &TurnId,
        call_id: &str,
        input: &serde_json::Value,
        _cancel_rx: &watch::Receiver<bool>,
    ) -> DispatchOutcome {
        let Some(tool) = crate::control_plane::control_plane_tool(tool_name) else {
            return DispatchOutcome::Failed(LoopError::UnimplementedControlPlane(tool_name.to_string()));
        };
        match tool.kind {
            qaqh_tool_core::v2::ControlPlaneKind::Ask => {
                match self.raise_ask(turn, call_id, input).await {
                    Err(error) => DispatchOutcome::Failed(LoopError::Db(error)),
                    Ok(crate::interaction_ctrl::AskRaise::Rejected(message)) => {
                        DispatchOutcome::Settled(false, message, Vec::new())
                    }
                    Ok(crate::interaction_ctrl::AskRaise::Suspended { interaction_id, receiver }) => {
                        DispatchOutcome::Suspended(SuspendedTool {
                            turn: turn.clone(),
                            interaction_id,
                            call_id: ToolCallId::new(call_id.to_string())
                                .expect("ask tool call id is caller-supplied non-empty text"),
                            tool_name: tool_name.to_string(),
                            input: input.clone(),
                            args_json: Some(input.to_string()),
                            kind: SuspendKind::Ask,
                            receiver: Some(crate::interaction_ctrl::SuspendReceiver::Ask(receiver)),
                        })
                    }
                }
            }
            qaqh_tool_core::v2::ControlPlaneKind::Handoff => {
                match self.run_handoff(turn, call_id, input).await {
                    Ok((ok, text)) => DispatchOutcome::Settled(ok, text, Vec::new()),
                    Err(error) => DispatchOutcome::Failed(error),
                }
            }
            qaqh_tool_core::v2::ControlPlaneKind::SetTitle => {
                match self.run_session_title(call_id, input).await {
                    Ok((ok, text)) => DispatchOutcome::Settled(ok, text, Vec::new()),
                    Err(error) => DispatchOutcome::Failed(error),
                }
            }
        }
    }

    pub(crate) async fn dispatch_tool(
        &self,
        turn: &TurnId,
        call_id: &str,
        tool_name: &str,
        input: &serde_json::Value,
        cancel_rx: &watch::Receiver<bool>,
        hook_denial: Option<&str>,
        hook_ask: Option<&str>,
    ) -> DispatchOutcome {
        if self.port.capabilities(tool_name).control_plane {
            return self
                .dispatch_control_plane(tool_name, turn, call_id, input, cancel_rx)
                .await;
        }
        let args = match serde_json::to_vec(input) {
            Ok(args) => args,
            Err(error) => {
                return DispatchOutcome::Failed(LoopError::Db(
                    qaqh_session::db::DbError::Corrupt(error.to_string()),
                ));
            }
        };
        let args_json = Some(String::from_utf8_lossy(&args).into_owned());

        if let Some(reason) = hook_denial {
            settle_failed(self, call_id, tool_name, args_json, "hook_denied", reason);
            self.observe_permission_denied(tool_name, input, turn, call_id, reason)
                .await;
            return DispatchOutcome::Settled(false, reason.to_string(), Vec::new());
        }
        if tool_name == qaqh_tool_core::PTC_TOOL_NAME {
            return crate::ptc_host::execute_run_code(
                self, turn, call_id, input, args_json, cancel_rx,
            )
            .await;
        }
        let request = ToolRequest {
            execution_id: ulid::Ulid::generate().to_string(),
            call_id: call_id.to_string(),
            turn_id: turn.as_str().to_string(),
            tool_name: tool_name.to_string(),
            read_only: !self.port.is_writeish(tool_name, input),
            args: args.clone(),
        };

        let mut admission = self.port.precheck(&request);

        if let Some(ask_reason) = hook_ask
            && matches!(admission, ToolAdmission::Authorized)
            && let Some(details) = self.port.hook_ask_details(tool_name, ask_reason)
        {
            admission = ToolAdmission::ApprovalRequired {
                details,
                offer: GrantOffer::default(),
            };
        }
        match admission {
            ToolAdmission::Denied(reason) => {
                settle_failed(self, call_id, tool_name, args_json, "permission_denied", &reason);
                self.observe_permission_denied(tool_name, input, turn, call_id, &reason).await;
                return DispatchOutcome::Settled(false, reason, Vec::new());
            }
            ToolAdmission::ApprovalRequired { details, offer } => {
                let mut pre_approved = false;
                if let Some(hooks) = self.hooks_ref() {
                    let cwd_str = self.current_cwd().to_string_lossy().to_string();
                    let gate = hooks
                        .permission_gate(tool_name, input.clone(), &cwd_str)
                        .await;
                    if let Some(gate) = gate {
                        match gate.decision {
                            Some(false) => {
                                let reason = gate.denial_reason.clone().unwrap_or_else(|| {
                                    "denied by hook".to_string()
                                });
                                settle_failed(self, call_id, tool_name, args_json, "hook_denied", &reason);
                                return DispatchOutcome::Settled(false, reason, Vec::new());
                            }
                            Some(true) => pre_approved = true,
                            None => {}
                        }
                    }
                }
                if pre_approved {
                    if let Err(error) =
                        crate::session_interaction::tool_back_to_declared(&self.owner, call_id).await
                    {
                        return DispatchOutcome::Failed(LoopError::Db(error));
                    }
                    self.port.grant_approval(ToolApprovalGrant {
                        interaction_id: format!("hook_{call_id}"),
                        call_id: call_id.to_string(),
                        execution_id: request.execution_id.clone(),
                        args_hash: crate::tool_job::WorkspaceToolPort::args_hash(&args),
                        workspace_root: self.port.workspace_root(),
                    });
                } else {
                    match self.raise_permission(turn, call_id, &details, &offer).await {
                        Err(error) => return DispatchOutcome::Failed(LoopError::Db(error)),
                        Ok((interaction_id, receiver)) => {
                            return DispatchOutcome::Suspended(SuspendedTool {
                                turn: turn.clone(),
                                interaction_id,
                                call_id: ToolCallId::new(call_id.to_string())
                                    .expect("tool call id is provider-supplied non-empty text"),
                                tool_name: tool_name.to_string(),
                                input: input.clone(),
                                args_json,
                                kind: SuspendKind::Permission {
                                    request,
                                    details,
                                    offer,
                                },
                                receiver: Some(crate::interaction_ctrl::SuspendReceiver::Permission(receiver)),
                            });
                        }
                    }
                }
            }
            ToolAdmission::Authorized => {}
        }

        self.execute_authorized(&request, tool_name, cancel_rx).await
    }

    async fn execute_authorized(
        &self,
        request: &ToolRequest,
        tool_name: &str,
        cancel_rx: &watch::Receiver<bool>,
    ) -> DispatchOutcome {
        let cancellation = qaqh_tools::workspace::tool_api::CancellationToken::new();
        if *cancel_rx.borrow() {
            cancellation.cancel();
        }
        {
            let mut rx = cancel_rx.clone();
            let cancellation = cancellation.clone();
            crate::session_loop::spawn_task(async move {
                loop {
                    if rx.changed().await.is_err() {
                        break;
                    }
                    if *rx.borrow() {
                        cancellation.cancel();
                        break;
                    }
                }
            });
        }
        let joined = self.port.execute(request, cancellation).await;
        let (ok, text, images) = match joined {
            Ok(output) => {
                let mut images = Vec::with_capacity(output.images.len());
                for image in &output.images {
                    match qaqh_config_schema::image_store::store_image_b64(&image.data, &image.mime_type) {
                        Ok(sha256) => match qaqh_protocol::ContentHash::from_hex(&sha256) {
                            Ok(hash) => images.push(ImageRefView {
                                hash,
                                len: image.data.len() as u64,
                                mime_type: image.mime_type.clone(),
                            }),
                            Err(error) => {
                                log::error!(
                                    "[loop] {} tool {tool_name} image hash invalid: {error}",
                                    self.session_id()
                                );
                            }
                        },
                        Err(error) => {
                            log::error!(
                                "[loop] {} tool {tool_name} image externalize failed: {error}",
                                self.session_id()
                            );
                        }
                    }
                }
                (true, output.text, images)
            }
            Err(failure) => {
                let raw_images = match &failure {
                    crate::tool_job::ToolFailure::TerminalError {
                        structured: Some(v2),
                        ..
                    } => v2.images.as_slice(),
                    _ => &[],
                };
                let mut images = Vec::with_capacity(raw_images.len());
                for image in raw_images {
                    match qaqh_config_schema::image_store::store_image_b64(&image.data, &image.mime_type) {
                        Ok(sha256) => match qaqh_protocol::ContentHash::from_hex(&sha256) {
                            Ok(hash) => images.push(ImageRefView {
                                hash,
                                len: image.data.len() as u64,
                                mime_type: image.mime_type.clone(),
                            }),
                            Err(error) => log::error!(
                                "[loop] {} tool {tool_name} error image hash invalid: {error}",
                                self.session_id()
                            ),
                        },
                        Err(error) => log::error!(
                            "[loop] {} tool {tool_name} error image externalize failed: {error}",
                            self.session_id()
                        ),
                    }
                }
                (false, failure_message(&failure), images)
            }
        };
        DispatchOutcome::Settled(ok, text, images)
    }

    pub(crate) async fn resume_suspended_tool(
        &self,
        suspended: SuspendedTool,
        answer: crate::interaction_ctrl::ResumeAnswer,
        cancel_rx: &watch::Receiver<bool>,
    ) -> DispatchOutcome {
        let SuspendedTool {
            turn,
            interaction_id,
            call_id,
            tool_name,
            input,
            args_json,
            kind,
            receiver: _,
        } = suspended;
        let call_id = call_id.as_str().to_string();
        match (kind, answer) {
            (SuspendKind::Ask, crate::interaction_ctrl::ResumeAnswer::Ask(reply)) => {
                match self.finish_ask(&turn, &call_id, &interaction_id, reply, cancel_rx).await {
                    Ok((ok, text)) => DispatchOutcome::Settled(ok, text, Vec::new()),
                    Err(error) => DispatchOutcome::Failed(LoopError::Db(error)),
                }
            }
            (
                SuspendKind::Permission {
                    request,
                    details,
                    offer,
                },
                crate::interaction_ctrl::ResumeAnswer::Permission(answer),
            ) => {
                let answer = answer.map(|answer| effective_answer(&offer, answer));
                let answer = match self
                    .finish_permission(&turn, &call_id, &interaction_id, answer, cancel_rx)
                    .await
                {
                    Ok(answer) => answer,
                    Err(error) => return DispatchOutcome::Failed(LoopError::Db(error)),
                };
                let grant_interaction_id = if let Some((interaction_id, answer)) = answer {
                    if !answer.approved {
                        settle_failed(
                            self,
                            &call_id,
                            &tool_name,
                            args_json,
                            "permission_denied",
                            "denied by user",
                        );
                        self.observe_permission_denied(
                            &tool_name,
                            &input,
                            &turn,
                            &call_id,
                            "denied by user",
                        )
                        .await;
                        return DispatchOutcome::Settled(false, "denied by user".into(), Vec::new());
                    }
                    self.apply_approved_permission(
                        &details,
                        &input,
                        &request,
                        &call_id,
                        answer,
                        &interaction_id,
                    )
                    .await;
                    interaction_id.as_str().to_string()
                } else {
                    if *cancel_rx.borrow() {
                        settle_cancelled(
                            self,
                            &call_id,
                            &tool_name,
                            args_json,
                            qaqh_tool_core::ToolCancellationReason::TurnCancel,
                        );
                        return DispatchOutcome::Settled(false, "cancelled".into(), Vec::new());
                    }
                    settle_failed(
                        self,
                        &call_id,
                        &tool_name,
                        args_json,
                        "permission_denied",
                        "permission interaction failed",
                    );
                    return DispatchOutcome::Settled(
                        false,
                        "permission interaction failed".into(),
                        Vec::new(),
                    );
                };

                if let Err(error) =
                    crate::session_interaction::tool_back_to_declared(&self.owner, &call_id).await
                {
                    return DispatchOutcome::Failed(LoopError::Db(error));
                }
                let _ = grant_interaction_id;
                self.execute_authorized(&request, &tool_name, cancel_rx).await
            }
            _ => DispatchOutcome::Failed(LoopError::Db(qaqh_session::db::DbError::Corrupt(
                "suspended tool resume answer kind mismatch".to_string(),
            ))),
        }
    }

    pub(crate) async fn apply_approved_permission(
        &self,
        details: &PermissionRequestView,
        input: &serde_json::Value,
        request: &ToolRequest,
        call_id: &str,
        answer: crate::ports::PermissionAnswer,
        interaction_id: &InteractionId,
    ) {
        let effective_scope = if answer.trust_folder && answer.scope == PermissionGrantScope::Once {
            PermissionGrantScope::Persistent
        } else {
            answer.scope
        };
        if matches!(
            effective_scope,
            PermissionGrantScope::Session | PermissionGrantScope::Persistent
        ) {
            self.port.grant_session_approval(details, input);
        }
        // B7 / P0-9：审批信任根先经 B4 过滤（自管理 / skill 路径及其祖先目录永不进入
        // trusted_dirs、writable_roots 或持久化信任库）。规划是纯函数：
        // `crate::tool_job::plan_approval_trust`（见 tool_job/approval_trust.rs）。
        let cwd = self.current_cwd();
        let workspace_root = qaqh_tools::workspace::resolve_target_path(cwd.clone());
        let trust_plan = crate::tool_job::plan_approval_trust(
            &details.category,
            &details.paths,
            &workspace_root,
            &cwd,
            effective_scope,
            answer.trust_folder,
        );
        for dir in &trust_plan.session_dirs {
            self.port.trust_dir(dir.clone());
        }
        if matches!(
            effective_scope,
            PermissionGrantScope::Session | PermissionGrantScope::Persistent
        ) && !details.category.eq_ignore_ascii_case("read")
            && trust_plan.session_dirs.is_empty()
            && !details.paths.is_empty()
        {
            log::info!(
                "[permission] approval for {:?} did not widen trusted_dirs (protected/ancestor/inside-workspace); concrete non-protected writes remain scoped to the single approved target",
                details.paths
            );
        }
        if let Some(store) = self.port.trusted_store.get().cloned().flatten() {
            for dir in &trust_plan.persistent_dirs {
                let trusted = dir.clone();
                let ws_for_trust = workspace_root.clone();
                let store = std::sync::Arc::clone(&store);
                tokio::task::spawn_blocking(move || {
                    store.trust_for_workspace(&ws_for_trust, &trusted)
                })
                .await
                .expect("trust_folder blocking task must not panic")
                .unwrap_or_else(|error| {
                    log::warn!("[permission] persistent trust write failed: {error}")
                });
            }
        }
        if let Some(cwd_dir) = &trust_plan.cwd_dir {
            self.port.trust_dir(cwd_dir.clone());
        }
        if answer.trust_folder || effective_scope == PermissionGrantScope::Persistent {
            if let Some(hooks) = self.hooks_ref() {
                hooks.trust_project();
            }
        }
        self.port.grant_approval(ToolApprovalGrant {
            interaction_id: interaction_id.as_str().to_string(),
            call_id: call_id.to_string(),
            execution_id: request.execution_id.clone(),
            args_hash: crate::tool_job::WorkspaceToolPort::args_hash(&request.args),
            workspace_root: self.port.workspace_root(),
        });
    }

    pub(crate) async fn file_ledger(&self) -> Result<Vec<crate::handoff::FileNote>, String> {
        let state = self
            .owner
            .snapshot()
            .await
            .map_err(|error| format!("读取会话事实失败: {error}"))?;
        Ok(crate::handoff::aggregate_file_notes(
            state
                .tool_calls
                .iter()
                .filter_map(|tool| tool.code_delta.as_ref()),
        ))
    }

    pub(crate) async fn run_handoff(
        &self,
        turn: &TurnId,
        call_id: &str,
        input: &serde_json::Value,
    ) -> Result<(bool, String), LoopError> {
        let args_json = serde_json::to_string(input).ok();
        let doc = match crate::handoff::parse_doc(input) {
            Ok(doc) => doc,
            Err(error) => {
                settle_failed(
                    self,
                    call_id,
                    crate::handoff::TOOL_NAME,
                    args_json,
                    "handoff_invalid_args",
                    &error,
                );
                return Ok((false, error));
            }
        };
        let claimed = self.claim_handoff(turn);
        if !claimed {
            let text = crate::handoff::duplicate_output(&self.session_id());
            settle_finished_text(self, call_id, crate::handoff::TOOL_NAME, &text);
            return Ok((true, text));
        }
        let context = self.last_context();
        let mirror = match self.file_ledger().await.and_then(|files| {
            crate::handoff::write_mirror(&self.session_id(), turn.as_str(), &doc, &files, context)
                .map(|path| (path, files))
        }) {
            Ok(result) => result,
            Err(error) => {
                self.release_handoff(turn);
                settle_failed(
                    self,
                    call_id,
                    crate::handoff::TOOL_NAME,
                    args_json,
                    "handoff_write_failed",
                    &error,
                );
                return Ok((false, error));
            }
        };
        let (path, files) = mirror;

        if let Err(error) = self.owner.mark_handoff_sealed().await {
            self.release_handoff(turn);
            let message = format!("交接封箱落库失败: {error}");
            settle_failed(
                self,
                call_id,
                crate::handoff::TOOL_NAME,
                args_json,
                "handoff_write_failed",
                &message,
            );
            return Ok((false, message));
        }

        let text = crate::handoff::success_output(
            &self.session_id(),
            turn.as_str(),
            &doc,
            &path,
            &files,
            context,
            crate::handoff::now_ms(),
        );

        self.emit_successor(crate::handoff::SuccessorMetadata {
            session_id: self.session_id().to_string(),
            turn_id: turn.as_str().to_string(),
            doc_path: path.display().to_string(),
            files: files.iter().map(|note| note.path.clone()).collect(),
        });
        self.engine.seal_closed();
        settle_finished_text(self, call_id, crate::handoff::TOOL_NAME, &text);
        Ok((true, text))
    }

    pub(crate) async fn run_session_title(
        &self,
        call_id: &str,
        input: &serde_json::Value,
    ) -> Result<(bool, String), LoopError> {
        let args_json = serde_json::to_string(input).ok();
        let title = match crate::session_title::parse_title(input) {
            Ok(title) => title,
            Err(error) => {
                settle_failed(
                    self,
                    call_id,
                    crate::session_title::TOOL_NAME,
                    args_json,
                    "set_title_invalid_args",
                    &error,
                );
                return Ok((false, error));
            }
        };

        let (_, source) = self.owner.title_state();
        if source.as_deref() == Some("user") {
            let message = "会话已由用户命名,模型不得覆盖;如需更改请由用户重命名。".to_string();
            settle_failed(
                self,
                call_id,
                crate::session_title::TOOL_NAME,
                args_json,
                "set_title_user_named",
                &message,
            );
            return Ok((false, message));
        }
        let result = self
            .owner
            .update_metadata(qaqh_session::db::sessions::SessionColumnPatch {
                title: Some(title.clone()),
                title_source: Some("auto".to_string()),
                ..Default::default()
            })

            .await;
        match result {
            Ok(_) => {
                let text = crate::session_title::success_output(&title);
                settle_finished_text(self, call_id, crate::session_title::TOOL_NAME, &text);
                Ok((true, text))
            }
            Err(error) => {
                let message = error.to_string();
                settle_failed(
                    self,
                    call_id,
                    crate::session_title::TOOL_NAME,
                    args_json,
                    "set_title_write_failed",
                    &message,
                );
                Ok((false, message))
            }
        }
    }
}
