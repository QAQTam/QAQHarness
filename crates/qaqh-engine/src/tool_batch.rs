#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::HashMap;

use qaqh_protocol::{BlockId, ContentRef, ToolCallId, TurnId};
use qaqh_protocol::{BlockKind, BlockView, ImageRefView};
#[cfg(test)]
use qaqh_config::provider::ProviderUsage;
#[cfg(test)]
use qaqh_llm::message::Message;
use tokio::sync::watch;

use crate::ports::{BoxFuture, HookDirectives, ToolBatch, ToolBatchOutcome, ToolExecutor};
use crate::context_manager::tool_result_message;
use crate::session_loop::{LoopError, SessionLoop};
use crate::session_persist::{RESPONSE_PERSIST_FAILED, persist_failure_message};
use crate::control_plane::{capabilities_of, control_plane_tool};
use qaqh_tool_core::v2::ControlPlaneKind;
use crate::tool_job::{ToolAdmission, ToolRequest};

type DispatchResult = crate::tool_dispatch::DispatchOutcome;

pub(crate) struct SuspendedBatch {
    pub turn: TurnId,
    pub suspended: crate::tool_dispatch::SuspendedTool,
    pub remaining: Vec<(String, String, serde_json::Value)>,
    pub skip_cause: Option<String>,
    pub hook_cwd: String,
    pub hook_rewrites: HashMap<String, serde_json::Value>,
    pub hook_denials: HashMap<String, String>,
    pub hook_asks: HashMap<String, String>,
    pub partial: crate::ports::ToolBatchOutcome,
    pub cancel: watch::Receiver<bool>,
}

pub(crate) fn tool_result_block(
    call_id: &str,
    turn: &TurnId,
    text: String,
    images: Vec<ImageRefView>,
) -> BlockView {
    BlockView {
        block_id: BlockId::new(format!("block_{}", ulid::Ulid::generate()))
            .expect("block id is kernel-generated ulid text"),
        turn_id: Some(turn.clone()),
        ord: 0,
        kind: BlockKind::ToolResult,
        content: ContentRef::Inline { text },
        tool_call_id: Some(
            ToolCallId::new(call_id.to_string())
                .expect("tool call id is caller-supplied non-empty text"),
        ),
        created_at_ms: qaqh_session::db::util::now_ms().max(0) as u64,
        actor: None,
        purpose: None,
        model: None,
        usage: None,
        generated_ms: None,
        images,
        attachments: Vec::new(),
        inter_agent: None,
        subagent_terminal: None,
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
impl SessionLoop {
    pub(crate) async fn execute_tool_batch(
        &self,
        turn: &TurnId,
        usage: Option<ProviderUsage>,
        tool_uses: &[(String, String, serde_json::Value)],
        cancel_rx: &watch::Receiver<bool>,
        hook_cwd: &str,
        hook_rewrites: &HashMap<String, serde_json::Value>,
        hook_denials: &HashMap<String, String>,
        hook_asks: &HashMap<String, String>,
    ) -> Option<(Vec<Message>, qaqh_tool_core::v2::TurnDirective)> {
        let outcome = self
            .execute_tool_batch_outcome(turn, tool_uses, cancel_rx, hook_cwd, hook_rewrites, hook_denials, hook_asks)
            .await;
        if outcome.persist_failure.is_some() {
            let _ = usage;
            return None;
        }
        Some((outcome.model_messages, outcome.directive))
    }
}

#[allow(clippy::too_many_arguments)]
impl SessionLoop {

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_tool_batch_outcome(
        &self,
        turn: &TurnId,
        tool_uses: &[(String, String, serde_json::Value)],
        cancel_rx: &watch::Receiver<bool>,
        hook_cwd: &str,
        hook_rewrites: &HashMap<String, serde_json::Value>,
        hook_denials: &HashMap<String, String>,
        hook_asks: &HashMap<String, String>,
    ) -> ToolBatchOutcome {
        let mut outcome = ToolBatchOutcome {
            results: Vec::new(),
            directive: qaqh_tool_core::v2::TurnDirective::default(),
            model_messages: Vec::with_capacity(tool_uses.len()),
            persist_failure: None,
            suspended: None,
        };
        self.batch_loop(
            turn,
            tool_uses,
            0,
            None,
            hook_cwd,
            hook_rewrites,
            hook_denials,
            hook_asks,
            cancel_rx,
            &mut outcome,
        )
        .await;
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn batch_loop(
        &self,
        turn: &TurnId,
        tool_uses: &[(String, String, serde_json::Value)],
        mut idx: usize,
        mut skip_cause: Option<String>,
        hook_cwd: &str,
        hook_rewrites: &HashMap<String, serde_json::Value>,
        hook_denials: &HashMap<String, String>,
        hook_asks: &HashMap<String, String>,
        cancel_rx: &watch::Receiver<bool>,
        outcome: &mut ToolBatchOutcome,
    ) {
        while idx < tool_uses.len() {
            let (call_id, name, raw_input) = &tool_uses[idx];
            let effective_input = hook_rewrites
                .get(call_id)
                .cloned()
                .unwrap_or_else(|| raw_input.clone());

            if let Some(ref cause_call_id) = skip_cause
                && !*cancel_rx.borrow()
            {
                let args = serde_json::to_vec(&effective_input).unwrap_or_default();
                let args_json = Some(String::from_utf8_lossy(&args).into_owned());
                let skip_req = ToolRequest {
                    execution_id: String::new(),
                    call_id: call_id.clone(),
                    turn_id: turn.as_str().to_string(),
                    tool_name: name.clone(),
                    read_only: !self.port.is_writeish(name, &effective_input),
                    args,
                };
                self.port.record_skipped_call(&skip_req, cause_call_id);
                let skip_text = format!(
                    "[SKIPPED] skipped after write/exclusive failure in call {cause_call_id}"
                );
                crate::tool_dispatch::settle_failed(
                    self,
                    call_id,
                    name,
                    args_json,
                    "batch_short_circuit",
                    &skip_text,
                );
                let text = self.append_context_footer(skip_text);
                if let Err(error) = self
                    .owner
                    .append_block(tool_result_block(call_id, turn, text.clone(), Vec::new()))
                    .await
                {
                    let message = error.to_string();
                    log::error!(
                        "[loop] {} tool {name} result persistence failed: {message}",
                        self.session_id()
                    );
                    outcome.persist_failure =
                        Some(("tool_result_persist_failed".to_string(), message));
                    return;
                }
                outcome
                    .model_messages
                    .push(tool_result_message(call_id, &text, false, &[]));
                outcome.results.push(settled_outcome(call_id, name, false));
                idx += 1;
                continue;
            }

            let mut wave_len = 0usize;
            for (c_id, c_name, c_raw) in &tool_uses[idx..] {
                let c_input = hook_rewrites
                    .get(c_id)
                    .cloned()
                    .unwrap_or_else(|| c_raw.clone());
                if !self.can_join_parallel_wave(
                    turn,
                    c_id,
                    c_name,
                    &c_input,
                    hook_denials,
                    hook_asks,
                ) {
                    break;
                }
                wave_len += 1;
            }

            if wave_len >= 2 {
                let wave_end = idx + wave_len;

                let wave_calls: Vec<(String, String, serde_json::Value)> = tool_uses
                    [idx..wave_end]
                    .iter()
                    .map(|(c_id, c_name, c_raw)| {
                        (
                            c_id.clone(),
                            c_name.clone(),
                            hook_rewrites
                                .get(c_id)
                                .cloned()
                                .unwrap_or_else(|| c_raw.clone()),
                        )
                    })
                    .collect();
                let mut wave_futures = Vec::with_capacity(wave_len);
                for (c_id, c_name, c_input) in &wave_calls {
                    wave_futures.push(self.dispatch_tool(
                        turn,
                        c_id,
                        c_name,
                        c_input,
                        cancel_rx,
                        None,
                        None,
                    ));
                }
                let wave_results = futures::future::join_all(wave_futures).await;
                for ((c_id, c_name, c_input), result) in
                    wave_calls.iter().zip(wave_results.into_iter())
                {
                    if self
                        .settle_batch_item(
                            turn,
                            c_id,
                            c_name,
                            c_input,
                            result,
                            hook_cwd,
                            outcome,
                        )
                        .await
                        .is_none()
                    {
                        return;
                    }
                }
                idx = wave_end;
                continue;
            }

            let result = self
                .dispatch_tool(
                    turn,
                    call_id,
                    name,
                    &effective_input,
                    cancel_rx,
                    hook_denials.get(call_id).map(String::as_str),
                    hook_asks.get(call_id).map(String::as_str),
                )
                .await;
            if let crate::tool_dispatch::DispatchOutcome::Suspended(suspended) = result {
                let interaction_id = suspended.interaction_id.clone();
                let call_id = suspended.call_id.clone();
                let partial = std::mem::replace(
                    outcome,
                    ToolBatchOutcome {
                        results: Vec::new(),
                        directive: qaqh_tool_core::v2::TurnDirective::default(),
                        model_messages: Vec::new(),
                        persist_failure: None,
                        suspended: None,
                    },
                );
                *self.suspended_batch.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    Some(SuspendedBatch {
                        turn: turn.clone(),
                        suspended,
                        remaining: tool_uses[idx + 1..].to_vec(),
                        skip_cause,
                        hook_cwd: hook_cwd.to_string(),
                        hook_rewrites: hook_rewrites.clone(),
                        hook_denials: hook_denials.clone(),
                        hook_asks: hook_asks.clone(),
                        partial,
                        cancel: cancel_rx.clone(),
                    });
                outcome.directive = qaqh_tool_core::v2::TurnDirective::PauseForInteraction;
                outcome.suspended = Some((interaction_id, call_id));
                return;
            }
            let ok = self
                .settle_batch_item(
                    turn,
                    call_id,
                    name,
                    &effective_input,
                    result,
                    hook_cwd,
                    outcome,
                )
                .await;
            let Some(ok) = ok else {
                return;
            };
            if !ok
                && !*cancel_rx.borrow()
                && !capabilities_of(name).control_plane
                && self.port.is_writeish(name, &effective_input)
            {
                skip_cause = Some(call_id.clone());
            }
            idx += 1;
        }
    }

    pub(crate) async fn resume_suspended_batch(
        &self,
        answer: crate::interaction_ctrl::ResumeAnswer,
    ) -> ToolBatchOutcome {
        let Some(cont) = self
            .suspended_batch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        else {
            return ToolBatchOutcome {
                results: Vec::new(),
                directive: qaqh_tool_core::v2::TurnDirective::default(),
                model_messages: Vec::new(),
                persist_failure: Some((
                    "interaction_resume_invalid".to_string(),
                    "no suspended batch to resume".to_string(),
                )),
                suspended: None,
            };
        };
        let SuspendedBatch {
            turn,
            suspended,
            remaining,
            mut skip_cause,
            hook_cwd,
            hook_rewrites,
            hook_denials,
            hook_asks,
            mut partial,
            cancel,
        } = cont;
        let call_id = suspended.call_id.as_str().to_string();
        let name = suspended.tool_name.clone();
        let effective_input = suspended.input.clone();
        let result = self
            .resume_suspended_tool(suspended, answer, &cancel)
            .await;
        let ok = self
            .settle_batch_item(
                &turn,
                &call_id,
                &name,
                &effective_input,
                result,
                &hook_cwd,
                &mut partial,
            )
            .await;
        let Some(ok) = ok else {
            return partial;
        };
        if !ok
            && !*cancel.borrow()
            && !capabilities_of(&name).control_plane
            && self.port.is_writeish(&name, &effective_input)
        {
            skip_cause = Some(call_id);
        }
        self.batch_loop(
            &turn,
            &remaining,
            0,
            skip_cause,
            &hook_cwd,
            &hook_rewrites,
            &hook_denials,
            &hook_asks,
            &cancel,
            &mut partial,
        )
        .await;
        partial
    }

    fn can_join_parallel_wave(
        &self,
        turn: &TurnId,
        call_id: &str,
        name: &str,
        effective_input: &serde_json::Value,
        hook_denials: &HashMap<String, String>,
        hook_asks: &HashMap<String, String>,
    ) -> bool {
        if capabilities_of(name).control_plane
            || hook_denials.contains_key(call_id)
            || hook_asks.contains_key(call_id)
            || !self.port.is_parallel_read_only(name, effective_input)
        {
            return false;
        }
        let Ok(args) = serde_json::to_vec(effective_input) else {
            return false;
        };
        let req = ToolRequest {
            execution_id: String::new(),
            call_id: call_id.to_string(),
            turn_id: turn.as_str().to_string(),
            tool_name: name.to_string(),
            read_only: true,
            args,
        };
        matches!(self.port.precheck(&req), ToolAdmission::Authorized)
    }

    fn append_context_footer(&self, text: String) -> String {
        match self.last_context() {
            Some(usage) => {
                let footer = crate::handoff::ctx_footer(usage.used_tokens, usage.window_tokens);
                if footer.is_empty() {
                    text
                } else {
                    format!("{text}{footer}")
                }
            }
            None => text,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn settle_batch_item(
        &self,
        turn: &TurnId,
        call_id: &str,
        name: &str,
        effective_input: &serde_json::Value,
        result: DispatchResult,
        hook_cwd: &str,
        outcome: &mut ToolBatchOutcome,
    ) -> Option<bool> {
        let (ok, text, image_refs) = match result {
            crate::tool_dispatch::DispatchOutcome::Settled(ok, text, images) => (ok, text, images),
            crate::tool_dispatch::DispatchOutcome::Suspended(_) => {
                log::error!(
                    "[loop] {} tool {name} suspended inside a parallel wave (fail-closed)",
                    self.session_id()
                );
                (false, "unexpected suspension in parallel wave".to_string(), Vec::new())
            }
            crate::tool_dispatch::DispatchOutcome::Failed(error) => {
                log::error!(
                    "[loop] {} tool {name} dispatch failed: {error}",
                    self.session_id()
                );
                if let Some(hooks) = self.hooks_ref() {
                    hooks
                        .observe(
                            qaqh_config::hooks::HookEventName::PostToolUseFailure,
                            qaqh_config::hooks::HookPayload::ToolUse {
                                tool_name: name.to_string(),
                                tool_input: effective_input.clone(),
                                tool_output: None,
                            },
                            hook_cwd,
                            Some(turn.as_str()),
                            Some(call_id),
                        )
                        .await;
                }
                if let LoopError::Db(db_err) = error {
                    let message = persist_failure_message(&db_err);
                    crate::tool_dispatch::settle_failed(
                        self,
                        call_id,
                        name,
                        serde_json::to_string(effective_input).ok(),
                        RESPONSE_PERSIST_FAILED,
                        &message,
                    );
                    outcome.persist_failure =
                        Some((RESPONSE_PERSIST_FAILED.to_string(), message));
                    return None;
                }
                (false, "tool dispatch failed".to_string(), Vec::new())
            }
        };
        if ok
            && control_plane_tool(name)
                .is_some_and(|tool| tool.kind == ControlPlaneKind::Handoff)
        {
            outcome.directive = qaqh_tool_core::v2::TurnDirective::TerminateTurn { sealed: true };
        }
        outcome.results.push(settled_outcome(call_id, name, ok));
        let text = self.append_context_footer(text);
        let text = if capabilities_of(name).control_plane {
            text
        } else if let Some(hooks) = self.hooks_ref() {
            let gate = hooks
                .post_tool_use_gate(name, effective_input.clone(), &text, hook_cwd)
                .await;
            match gate {
                None => text,
                Some(gate) => {
                    let mut text = gate.output_replacement.unwrap_or(text);
                    for context in gate.additional_context {
                        text.push_str(&format!("\n[hooks] {context}"));
                    }
                    for reason in gate.block_reasons {
                        text.push_str(&format!("\n[hooks] {reason}"));
                    }
                    text
                }
            }
        } else {
            text
        };
        if let Err(error) = self
            .owner
            .append_block(tool_result_block(call_id, turn, text.clone(), image_refs.clone()))
            .await
        {
            let message = error.to_string();
            log::error!(
                "[loop] {} tool {name} result persistence failed: {message}",
                self.session_id()
            );
            outcome.persist_failure = Some(("tool_result_persist_failed".to_string(), message));
            return None;
        }
        outcome
            .model_messages
            .push(tool_result_message(call_id, &text, ok, &image_refs));
        Some(ok)
    }
}

fn settled_outcome(call_id: &str, tool_name: &str, ok: bool) -> crate::turn_engine::SettledToolOutcome {
    crate::turn_engine::SettledToolOutcome {
        call_id: ToolCallId::new(call_id.to_string())
            .expect("tool call id is caller-supplied non-empty text"),
        tool_name: tool_name.to_string(),
        ok,
        model_text: String::new(),
    }
}

impl ToolExecutor for SessionLoop {
    fn execute_batch(&self, batch: ToolBatch) -> BoxFuture<'_, ToolBatchOutcome> {
        Box::pin(async move {
            let uses: Vec<(String, String, serde_json::Value)> = batch
                .uses
                .iter()
                .map(|use_| {
                    (
                        use_.call_id.as_str().to_string(),
                        use_.tool_name.clone(),
                        use_.input.clone(),
                    )
                })
                .collect();
            let HookDirectives { cwd, denials, asks } = &batch.hook;
            self.execute_tool_batch_outcome(
                &batch.turn_id,
                &uses,
                &batch.cancel,
                cwd,
                &HashMap::new(),
                denials,
                asks,
            )
            .await
        })
    }
}
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use qaqh_protocol::TurnId;
    use qaqh_session::db as db_store;
    use qaqh_session::owner::OwnerDirectory;
    use qaqh_tool_core::permission::ToolCategory;
    use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};
    use qaqh_tool_core::v2::{
        AsyncTool, BoxToolFuture, ErrorDetail, ErrorStage, ErasedAsyncTool, ResourceScope,
        ToolArtifact, ToolDomain, ToolErrorCode, ToolFailure, ToolSpec,
    };
    use qaqh_llm::message::ContentBlock;
    use tokio::sync::{Barrier, watch};

    use crate::provider_job::ProviderRequestSpec;
    use crate::session_loop::SessionLoop;
    use crate::session_persist;
    use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

    fn fake_tool(
        name: &'static str,
        category: ToolCategory,
        concurrency: Concurrency,
        counter: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
        barrier: Option<Arc<Barrier>>,
        fail: bool,
    ) -> ErasedAsyncTool {
        struct Probe {
            name: &'static str,
            category: ToolCategory,
            concurrency: Concurrency,
            counter: Arc<AtomicUsize>,
            peak: Arc<AtomicUsize>,
            barrier: Option<Arc<Barrier>>,
            fail: bool,
        }

        impl AsyncTool for Probe {
            type Args = ();

            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: ToolName::new(self.name).unwrap(),
                    domain: ToolDomain::ControlPlane,
                    description: format!("probe {}", self.name),
                    routing_hint: None,
                    category: self.category,
                    risk: qaqh_tool_core::ToolRisk::ReadOnly,
                    capabilities: ToolCapabilities {
                        concurrency: self.concurrency,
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
                _ctx: Arc<qaqh_tools::workspace::tool_api::ToolCallContext>,
                _args: Self::Args,
            ) -> BoxToolFuture {
                let counter = Arc::clone(&self.counter);
                let peak = Arc::clone(&self.peak);
                let barrier = self.barrier.clone();
                let fail = self.fail;
                let name = self.name;
                Box::pin(async move {
                    let active = counter.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(active, Ordering::SeqCst);
                    if let Some(barrier) = barrier {
                        barrier.wait().await;
                    }
                    counter.fetch_sub(1, Ordering::SeqCst);
                    if fail {
                        Err(ToolFailure::new(
                            ErrorStage::Execution,
                            ToolErrorCode::new("write_boom"),
                            ErrorDetail::IoFault {
                                reason: "boom".into(),
                            },
                        ))
                    } else {
                        Ok(ToolArtifact::ControlAck {
                            tool: name.to_string(),
                            message: format!("ok-{name}"),
                        })
                    }
                })
            }
        }

        ErasedAsyncTool::erase(Probe {
            name,
            category,
            concurrency,
            counter,
            peak,
            barrier,
            fail,
        })
    }

    async fn setup_batch_loop(
        session_id: &str,
        tools: Vec<ErasedAsyncTool>,
    ) -> (Arc<SessionLoop>, tempfile::TempDir, Arc<OwnerDirectory>, TurnId) {
        let dir = tempfile::tempdir().unwrap();
        let owners = Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).unwrap());
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: session_id.into(),
                parent_session_id: None,
                title: "batch".into(),
                title_source: Some("user".into()),
                cwd: None,
                model: None,
                tool_mode: None,
                model_selection: None,
                custom_tools: None,
                frozen_annotation: None,
                ephemeral: false,
            })
            .await
            .unwrap();
        let mut mgr = qaqh_tools::workspace::ToolManager::new();
        let reg = qaqh_tool_core::v2::NativeToolRegistry::build(tools).unwrap();
        mgr.install_native_registry(reg.clone());
        let port = Arc::new(WorkspaceToolPort::new(
            session_id,
            Arc::new(std::sync::Mutex::new(mgr)),
            ToolPolicySnapshot::workspace_write(dir.path()),
            owner.lifecycle(),
            Arc::new(qaqh_tools::process::exec_session::ExecSessionManager::new()),
        ));
        port.install_native_registry(reg);
        let provider = qaqh_llm::ProviderConfig::chat(
            "http://127.0.0.1:0",
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config::provider::ThinkingParamMode::OpenAi,
            qaqh_config::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        let spec = ProviderRequestSpec::new(provider, 1024);
        let loop_ = SessionLoop::new(session_id, Arc::clone(&owner), port, spec, dir.path().to_path_buf());
        let turn = TurnId::new("T-BATCH").expect("batch test turn id is static text");
        owner
            .start_turn(turn.as_str(), Some("IN-BATCH".into()))
            .await
            .unwrap();
        (loop_, dir, owners, turn)
    }

    #[tokio::test]
    async fn contiguous_parallel_read_only_wave_executes_concurrently_and_settles_in_order() {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(2));
        let tools = vec![
            fake_tool(
                "read_one",
                ToolCategory::Read,
                Concurrency::Parallel,
                Arc::clone(&active),
                Arc::clone(&peak),
                Some(Arc::clone(&barrier)),
                false,
            ),
            fake_tool(
                "read_two",
                ToolCategory::Read,
                Concurrency::Parallel,
                Arc::clone(&active),
                Arc::clone(&peak),
                Some(Arc::clone(&barrier)),
                false,
            ),
        ];
        let (loop_, _dir, _owners, turn) = setup_batch_loop("SES-WAVE-CONC", tools).await;
        let uses = vec![
            ("c1".to_string(), "read_one".to_string(), serde_json::Value::Null),
            ("c2".to_string(), "read_two".to_string(), serde_json::Value::Null),
        ];
        for (call_id, name, input) in &uses {
            session_persist::declare_tool_call(&loop_.owner, &turn, call_id, name, input)
                .await
                .unwrap();
        }
        let (_tx, cancel_rx) = watch::channel(false);
        let (messages, handed_off) = tokio::time::timeout(
            Duration::from_secs(3),
            loop_.execute_tool_batch(
                &turn,
                None,
                &uses,
                &cancel_rx,
                ".",
                &HashMap::new(),
                &HashMap::new(),
                &HashMap::new(),
            ),
        )
        .await
        .expect("parallel read-only barrier must not deadlock")
        .expect("batch continues");

        assert_eq!(handed_off, qaqh_tool_core::v2::TurnDirective::Continue);
        assert!(
            peak.load(Ordering::SeqCst) >= 2,
            "expected concurrent execution >= 2, got {}",
            peak.load(Ordering::SeqCst)
        );
        assert_eq!(messages.len(), 2);
        let ids: Vec<&str> = messages
            .iter()
            .filter_map(|m| match m.content.first() {
                Some(ContentBlock::ToolResult { tool_use_id, .. }) => Some(tool_use_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec!["c1", "c2"], "settlement must keep declaration order");
    }

    #[tokio::test]
    async fn failing_write_tool_short_circuits_remaining_calls_and_audits_skipped() {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let ran_tail = Arc::new(AtomicUsize::new(0));
        let tools = vec![
            fake_tool(
                "write_fail",
                ToolCategory::Write,
                Concurrency::Serial,
                Arc::clone(&active),
                Arc::clone(&peak),
                None,
                true,
            ),
            fake_tool(
                "read_after",
                ToolCategory::Read,
                Concurrency::Parallel,
                Arc::clone(&ran_tail),
                Arc::clone(&peak),
                None,
                false,
            ),
        ];
        let (loop_, _dir, _owners, turn) = setup_batch_loop("SES-WAVE-SKIP", tools).await;
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let c1 = format!("cw-{uniq}");
        let c2 = format!("cr-{uniq}");
        let uses = vec![
            (c1.clone(), "write_fail".to_string(), serde_json::Value::Null),
            (c2.clone(), "read_after".to_string(), serde_json::Value::Null),
        ];
        for (call_id, name, input) in &uses {
            session_persist::declare_tool_call(&loop_.owner, &turn, call_id, name, input)
                .await
                .unwrap();
        }
        let (_tx, cancel_rx) = watch::channel(false);
        let (messages, _) = loop_
            .execute_tool_batch(
                &turn,
                None,
                &uses,
                &cancel_rx,
                ".",
                &HashMap::new(),
                &HashMap::new(),
                &HashMap::new(),
            )
            .await
            .expect("batch settles");
        assert_eq!(ran_tail.load(Ordering::SeqCst), 0, "skipped tool must not run");
        assert_eq!(messages.len(), 2);
        match messages[1].content.first() {
            Some(ContentBlock::ToolResult { result, .. }) => {
                assert_eq!(result.status, qaqh_tool_core::tool_payload::ToolStatus::Error);
                assert!(result.model_text().contains("[SKIPPED]"));
                assert!(result.model_text().contains(&c1));
            }
            other => panic!("expected error ToolResult, got {other:?}"),
        }

        let audit_path = qaqh_tools::workspace::audit::audit_dir().join("v2.jsonl");
        let raw = std::fs::read_to_string(&audit_path).expect("v2 ledger exists");
        let skip_rec = raw
            .lines()
            .filter_map(|line| serde_json::from_str::<qaqh_tools::workspace::audit::v2::Record>(line).ok())
            .rfind(|rec| rec.actor.call_id == c2)
            .expect("skip audit record present");
        assert_eq!(
            skip_rec.causal.terminal,
            Some(qaqh_tools::workspace::audit::v2::TerminalState::Skipped {
                cause_call_id: c1,
            })
        );
    }
}
