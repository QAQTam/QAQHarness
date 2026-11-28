//! 单工具派发与控制面工具（自 `session_loop.rs` 拆出）。
//!
//! 职责边界:
//! - `dispatch_tool`:precheck → 权限/ask 交互 → port 派发(生命周期事件由
//!   port 自身结算,这里只取回传文本);
//! - 控制面工具(ask/handoff/session_title)不走 port、不经权限审批,自收尾;
//! - 结算助手(settle_*):`ToolSettlement` 的 loop 侧生产点——失败卡经
//!   [`crate::tool_job::v3_failure`] 统一脱敏,成功回执携带强类型
//!   `ControlAck` 视图;真实工具调用的 view/failure 来自
//!   `dispatch_authorized_v2_with_causal` 透传(tool_job)。

use qaqh_core_vocab::{PermissionGrantScope, TurnId};
use qaqh_ringing_v3::{ImageRefView, ToolArtifactView};
use qaqh_session::owner::ToolSettlement;
use tokio::sync::watch;

use crate::session_loop::{LoopError, SessionLoop};
use crate::tool_job::{ToolAdmission, ToolApprovalGrant, ToolFailure, ToolRequest};

/// 控制面工具豁免 hooks(ADR-0038):ask/handoff/session_title 不走 port
/// 派发,同样不进 PreToolUse/PostToolUse 门。
pub(crate) fn is_control_plane_tool(tool_name: &str) -> bool {
    tool_name == "ask"
        || tool_name == crate::handoff::TOOL_NAME
        || tool_name == crate::session_title::TOOL_NAME
}

/// 失败卡的模型回传文本(策略/启动/执行/终态共用)。
pub(crate) fn failure_message(failure: &ToolFailure) -> String {
    match failure {
        ToolFailure::Denied(reason)
        | ToolFailure::NotStarted(reason)
        | ToolFailure::AfterStart(reason) => reason.clone(),
        ToolFailure::TerminalError(message) => message.clone(),
    }
}

// ── 结算助手(loop 侧 ToolSettlement 生产点) ──────────────────────────────

/// 结算基底:loop 侧结算不带 metrics/effects/code_delta(executor 侧结算
/// 由 tool_job 携带真实执行事实)。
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

/// 控制面工具的成功回执:输出文本 + 强类型 `ControlAck` 视图。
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

// ── 派发 ─────────────────────────────────────────────────────────────────

impl SessionLoop {
    /// 单个工具的完整执行:precheck → 权限/ask 交互 → port 派发。
    /// 返回 (是否成功, 回传模型的文本, 工具图)。port 自身结算生命周期事件。
    /// ADR-0038:`hook_denial` = PreToolUse deny 理由(直接失败结算);
    /// `hook_ask` = hook ask 理由(策略放行也强制权限交互)。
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
        // ask:答案来自交互应答,不走 port。
        if tool_name == "ask" {
            return self
                .run_ask(turn, call_id, input, cancel_rx)
                .await
                .map(|(ok, text)| (ok, text, Vec::new()))
                .map_err(LoopError::Db);
        }
        // handoff 是控制面工具:不走 port,不经权限审批,自己收尾生命周期。
        if tool_name == crate::handoff::TOOL_NAME {
            return self
                .run_handoff(turn, call_id, input)
                .await
                .map(|(ok, text)| (ok, text, Vec::new()));
        }
        // session_title 同为控制面工具:直落 owner 唯一写口,命名后回合照常继续。
        if tool_name == crate::session_title::TOOL_NAME {
            return self
                .run_session_title(call_id, input)
                .await
                .map(|(ok, text)| (ok, text, Vec::new()));
        }
        let args = serde_json::to_vec(input).map_err(|error| {
            LoopError::Db(qaqh_session::db::DbError::Corrupt(error.to_string()))
        })?;
        let args_json = Some(String::from_utf8_lossy(&args).into_owned());
        // ADR-0038 PreToolUse deny:直接失败结算,理由回模型,不进权限与执行。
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
        // ADR-0038 hook ask:策略放行也升级为权限交互(详情取描述符真值;
        // 控制面/未在册工具拿不到详情,按原 admission 直通)。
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
                // ADR-0038 PermissionRequest 门:hook 预答 allow/deny;None =
                // 不干预,照常升起交互。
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
                                        // v4.10 P5-3：持久信任写入改走 QaqhService 持有的
                                        // `TrustedFolderStore`（进程级 static 全局已删）。
                                        // L-29(P1-0d)：落盘是同步磁盘 IO，不得压在
                                        // async worker 上；闭包 panic 即缺陷，按同步
                                        // 原语义向外传播。落盘失败（trust 返回 Err）
                                        // 只告警不降级——本回合的会话内 trust 已生效。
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
                            // ADR-0038:统一 folder trust 同款语义——信任决定同时
                            // 放行本 workspace 的项目作用域 hooks(独立 store)。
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
                // 迁移表:权限允许后回到 declared,等真正进入执行再 running。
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

        // 取消投影:per-turn watch → CancellationToken。P1-1 起旗标由 token
        // 持有,`cancel()` 同时唤醒挂在 `cancelled()` 上的 MCP/LSP 桥任务。
        // 本任务仍是 watch 的唯一读取方:工具面只见 token,不见 watch。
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
                // 工具图外置落盘(A-2 L0):内容寻址幂等,失败丢弃该图并留痕
                // ——图缺失只少一张图,不能让整个工具结果翻成失败。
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
                                    self.session_id
                                );
                            }
                        },
                        Err(error) => {
                            log::error!(
                                "[loop] {} tool {tool_name} image externalize failed: {error}",
                                self.session_id
                            );
                        }
                    }
                }
                (true, output.text, images)
            }
            // port 已在 execute 内结算生命周期;这里只取回传文本。
            Err(failure) => (false, failure_message(&failure), Vec::new()),
        })
    }

    /// 本会话改过的文件清单:来源是 `tool_calls.code_delta`(每会话、已落库的事实),
    /// 不是 `file_state` 那张进程级台账——后者会把别的会话混进来。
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

    /// 执行交接:解析 → 台账 → 落盘 → 回一份机器可读的工具输出。
    ///
    /// 任何一步失败都当**交接失败**报错(模型可重调用),绝不静默降级成
    /// 「没写成文档也算交接成功」。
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
        let claimed = {
            let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            sm.claim_handoff(turn)
        };
        if !claimed {
            let text = crate::handoff::duplicate_output(&self.session_id);
            settle_finished_text(self, call_id, crate::handoff::TOOL_NAME, &text);
            return Ok((true, text));
        }
        let context = self.last_context();
        let mirror = match self.file_ledger().await.and_then(|files| {
            crate::handoff::write_mirror(&self.session_id, turn.as_str(), &doc, &files, context)
                .map(|path| (path, files))
        }) {
            Ok(result) => result,
            Err(error) => {
                {
                    let mut sm =
                        self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    sm.release_handoff(turn);
                }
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
        // ADR-0015 切片F / ADR-0016 切片0:先封箱后回执——客户端看到
        // ToolFinished(handoff) 时 DB 权威已是"已封箱","回执先于封箱"的
        // 竞态窗不复存在。封箱写库失败 = 交接失败:释放回合级幂等标记让模型
        // 重试,绝不"看起来交接成功"(宪法 5)。
        if let Err(error) = self.owner.mark_handoff_sealed().await {
            {
                let mut sm =
                    self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                sm.release_handoff(turn);
            }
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
        // T0 权威时刻随机器面回执下发:封箱已落库,取同一时刻作为倒计时起点。
        let text = crate::handoff::success_output(
            &self.session_id,
            turn.as_str(),
            &doc,
            &path,
            &files,
            context,
            crate::handoff::now_ms(),
        );
        // 封箱即闭门(ADR-0016 切片0):封箱前入队的输入一律不再在死线上开
        // 回合——余量路由到后继线。send_input 的 closed 检查从此拒绝一切新
        // 输入,终态后的排水因此天然为空。
        {
            let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            sm.seal_closed();
        }
        settle_finished_text(self, call_id, crate::handoff::TOOL_NAME, &text);
        Ok((true, text))
    }

    /// 模型自命名:校验 → 用户命名守卫 → `owner::update_metadata`(title +
    /// title_source=auto,成功即发 `session_meta_changed`)。工具留在请求面,
    /// 任务需求变化时可重新生成。不占用回合终态。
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
                    "session_title_invalid_args",
                    &error,
                );
                return Ok((false, error));
            }
        };
        // 声明闸口只在 assembly 时判定;会话中途被用户改名时写口必须再挡一次:
        // 用户命名的会话不许模型覆盖。
        let (_, source) = self.owner.title_state();
        if source.as_deref() == Some("user") {
            let message = "会话已由用户命名,模型不得覆盖;如需更改请由用户重命名。".to_string();
            settle_failed(
                self,
                call_id,
                crate::session_title::TOOL_NAME,
                args_json,
                "session_title_user_named",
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
            // L-03 的第③条路径:模型自命名原本在 async 回合任务里同步
            // `rx.recv()` 等泵——现在就地 await,回合任务不再钉住 worker。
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
                    "session_title_write_failed",
                    &message,
                );
                Ok((false, message))
            }
        }
    }
}

