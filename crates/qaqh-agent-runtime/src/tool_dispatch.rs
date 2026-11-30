use qaqh_core_vocab::{PermissionGrantScope, TurnId};
use qaqh_ringing_v3::{ImageRefView, ToolArtifactView};
use qaqh_session::owner::ToolSettlement;
use tokio::sync::watch;

use crate::session_loop::{LoopError, SessionLoop};
use crate::tool_job::{ToolAdmission, ToolApprovalGrant, ToolFailure, ToolRequest};

pub(crate) fn failure_message(failure: &ToolFailure) -> String {
    match failure {
        ToolFailure::Denied(reason)
        | ToolFailure::NotStarted(reason)
        | ToolFailure::AfterStart(reason) => reason.clone(),
        ToolFailure::TerminalError(message) => message.clone(),
    }
}

fn base_settlement(call_id: &str, tool_name: &str, status: &'static str) -> ToolSettlement {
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
    _reason: qaqh_types::ToolCancellationReason,
) {
    let settlement = base_settlement(call_id, tool_name, "cancelled");
    this.lifecycle.settled(call_id, tool_name, args_json, settlement);
}

impl SessionLoop {
    async fn dispatch_control_plane(
        &self,
        tool_name: &str,
        turn: &TurnId,
        call_id: &str,
        input: &serde_json::Value,
        cancel_rx: &watch::Receiver<bool>,
    ) -> Result<(bool, String, Vec<ImageRefView>), LoopError> {
        let Some(tool) = crate::control_plane::control_plane_tool(tool_name) else {
            return Err(LoopError::UnimplementedControlPlane(tool_name.to_string()));
        };
        match tool.kind {
            qaqh_tool_core::v2::ControlPlaneKind::Ask => self
                .run_ask(turn, call_id, input, cancel_rx)
                .await
                .map(|(ok, text)| (ok, text, Vec::new()))
                .map_err(LoopError::Db),
            qaqh_tool_core::v2::ControlPlaneKind::Handoff => self
                .run_handoff(turn, call_id, input)
                .await
                .map(|(ok, text)| (ok, text, Vec::new())),
            qaqh_tool_core::v2::ControlPlaneKind::SetTitle => self
                .run_session_title(call_id, input)
                .await
                .map(|(ok, text)| (ok, text, Vec::new())),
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
    ) -> Result<(bool, String, Vec<ImageRefView>), LoopError> {
        if self.port.capabilities(tool_name).control_plane {
            return self
                .dispatch_control_plane(tool_name, turn, call_id, input, cancel_rx)
                .await;
        }
        let args = serde_json::to_vec(input).map_err(|error| {
            LoopError::Db(qaqh_session::db::DbError::Corrupt(error.to_string()))
        })?;
        let args_json = Some(String::from_utf8_lossy(&args).into_owned());

        if let Some(reason) = hook_denial {
            settle_failed(self, call_id, tool_name, args_json, "hook_denied", reason);
            self.observe_permission_denied(tool_name, input, turn, call_id, reason)
                .await;
            return Ok((false, reason.to_string(), Vec::new()));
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
            admission = ToolAdmission::ApprovalRequired { details };
        }
        match admission {
            ToolAdmission::Denied(reason) => {
                settle_failed(self, call_id, tool_name, args_json, "permission_denied", &reason);
                self.observe_permission_denied(tool_name, input, turn, call_id, &reason).await;
                return Ok((false, reason, Vec::new()));
            }
            ToolAdmission::ApprovalRequired { details } => {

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
                                return Ok((false, reason, Vec::new()));
                            }
                            Some(true) => pre_approved = true,
                            None => {}
                        }
                    }
                }
                let grant_interaction_id = if pre_approved {
                    String::new()
                } else {
                    let Some((interaction_id, answer)) = self
                        .request_permission(turn, call_id, &details, cancel_rx)
                        .await?
                    else {
                        if *cancel_rx.borrow() {
                            settle_cancelled(
                                self,
                                call_id,
                                tool_name,
                                args_json,
                                qaqh_types::ToolCancellationReason::TurnCancel,
                            );
                            return Ok((false, "cancelled".into(), Vec::new()));
                        }
                        settle_failed(
                            self,
                            call_id,
                            tool_name,
                            args_json,
                            "permission_denied",
                            "permission interaction failed",
                        );
                        return Ok((false, "permission interaction failed".into(), Vec::new()));
                    };
                    if answer.approved {
                        let effective_scope = if answer.trust_folder
                            && answer.scope == PermissionGrantScope::Once
                        {
                            PermissionGrantScope::Persistent
                        } else {
                            answer.scope
                        };
                        if matches!(
                            effective_scope,
                            PermissionGrantScope::Session | PermissionGrantScope::Persistent
                        ) {
                            self.port.grant_session_approval(&details, input);
                            let workspace_root =
                                qaqh_workspace::resolve_target_path(self.current_cwd());
                            for path_str in &details.paths {
                                let resolved =
                                    qaqh_workspace::resolve_target_path(std::path::PathBuf::from(path_str));
                                if !resolved.starts_with(&workspace_root) {
                                    let dir_to_trust = if resolved.is_dir() {
                                        resolved
                                    } else {
                                        resolved
                                            .parent()
                                            .map(std::path::Path::to_path_buf)
                                            .unwrap_or(resolved)
                                    };
                                    self.port.trust_dir(dir_to_trust.clone());
                                    if effective_scope == PermissionGrantScope::Persistent {

                                        if let Some(store) = self
                                            .port
                                            .trusted_store
                                            .get()
                                            .cloned()
                                            .flatten()
                                        {
                                            let trusted = dir_to_trust.clone();
                                            tokio::task::spawn_blocking(move || {
                                                store.trust(&trusted)
                                            })
                                            .await
                                            .expect("trust_folder blocking task must not panic")
                                            .unwrap_or_else(|error| {
                                                log::warn!(
                                                    "[permission] persistent trust write failed: {error}"
                                                )
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        if answer.trust_folder
                            || effective_scope == PermissionGrantScope::Persistent
                        {
                            let cwd = self.current_cwd();
                            self.port.trust_dir(cwd);

                            if let Some(hooks) = self.hooks_ref() {
                                hooks.trust_project();
                            }
                        }
                    }
                    if !answer.approved {
                        settle_failed(
                            self,
                            call_id,
                            tool_name,
                            args_json,
                            "permission_denied",
                            "denied by user",
                        );
                        self.observe_permission_denied(
                            tool_name,
                            input,
                            turn,
                            call_id,
                            "denied by user",
                        )
                        .await;
                        return Ok((false, "denied by user".into(), Vec::new()));
                    }
                    interaction_id.as_str().to_string()
                };

                crate::session_interaction::tool_back_to_declared(&self.owner, call_id).await?;
                self.port.grant_approval(ToolApprovalGrant {
                    interaction_id: if grant_interaction_id.is_empty() {
                        format!("hook_{call_id}")
                    } else {
                        grant_interaction_id
                    },
                    call_id: call_id.to_string(),
                    execution_id: request.execution_id.clone(),
                    args_hash: crate::tool_job::WorkspaceToolPort::args_hash(&args),
                    workspace_root: self.port.workspace_root(),
                });
            }
            ToolAdmission::Authorized => {}
        }

        let cancellation = qaqh_workspace::tool_api::CancellationToken::new();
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
        let joined = self.port.execute(&request, cancellation).await;
        Ok(match joined {
            Ok(output) => {

                let mut images = Vec::with_capacity(output.images.len());
                for image in &output.images {
                    match qaqh_types::image_store::store_image_b64(&image.data, &image.mime_type) {
                        Ok(sha256) => match qaqh_core_vocab::ContentHash::from_hex(&sha256) {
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

            Err(failure) => (false, failure_message(&failure), Vec::new()),
        })
    }

    pub(crate) async fn file_ledger(&self) -> Result<Vec<crate::handoff::FileNote>, String> {
        let state = self
            .owner
            .snapshot()
            .await
            .map_err(|error| format!("读取会话事实失败: {error}"))?;
        let mut notes: Vec<crate::handoff::FileNote> = Vec::new();
        for tool in &state.tool_calls {
            let Some(delta) = tool.code_delta.as_ref() else {
                continue;
            };
            let Some(path) = delta.file.as_ref() else {
                continue;
            };
            match notes.iter_mut().find(|note| &note.path == path) {
                Some(note) => {
                    note.added = note
                        .added
                        .saturating_add(usize::try_from(delta.lines_added).unwrap_or(usize::MAX));
                    note.removed = note.removed.saturating_add(
                        usize::try_from(delta.lines_removed).unwrap_or(usize::MAX),
                    );
                }
                None => notes.push(crate::handoff::FileNote {
                    path: path.clone(),
                    added: usize::try_from(delta.lines_added).unwrap_or(usize::MAX),
                    removed: usize::try_from(delta.lines_removed).unwrap_or(usize::MAX),
                }),
            }
        }
        notes.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(notes)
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
        let claimed = self.engine.claim_handoff(turn);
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
                self.engine.release_handoff(turn);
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
            self.engine.release_handoff(turn);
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

