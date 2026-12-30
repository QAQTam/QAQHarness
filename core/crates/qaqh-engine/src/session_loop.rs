#![cfg_attr(not(test), forbid(unsafe_code))]

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, RwLock};

use qaqh_protocol::{ActivityState, ToolMode, TurnId};
use qaqh_session::owner::SessionOwner;

use crate::turn_engine::DriverMsg;
use crate::turn_engine::{LoopEffect, LoopInput, TurnConfig, TurnEngine};
pub use crate::ports::PermissionAnswer;
use crate::ports::{AskReply, HooksCell};
use crate::ports::SessionSink as _;
use crate::provider_job::ProviderRequestSpec;
pub use crate::session_input::InterAgentDelivery;
use crate::session_input::{
    SessionTurnInput, owner_input_block, queued_turn_input_from,
};
use crate::tool_job::WorkspaceToolPort;

pub use crate::ports::{LoopError, TurnTerminalNotice, TurnTerminalPort, WorkspaceResolver};
pub(crate) use crate::ports::{read_clone, spawn_task};

pub struct SessionLoop {
    pub(crate) engine: Arc<TurnEngine>,
    pub(crate) runtime: Mutex<Option<crate::turn_runtime::TurnRuntime>>,
    pub(crate) owner: Arc<SessionOwner>,
    pub(crate) port: Arc<WorkspaceToolPort>,
    pub(crate) lifecycle: qaqh_session::owner::ToolLifecycle,
    spec: RwLock<ProviderRequestSpec>,
    cwd: RwLock<PathBuf>,

    pub(crate) last_occupancy: Mutex<Option<crate::context_usage::ContextUsage>>,

    pub(crate) activity_out: RwLock<Option<Arc<crate::session_sink::ActivityEmit>>>,

    terminal_port: RwLock<Option<TurnTerminalPort>>,

    pub(crate) hooks: Arc<HooksCell>,

    workspace_resolver: RwLock<Option<WorkspaceResolver>>,

    pub(crate) broker: crate::interaction_broker::InteractionBroker,

    tool_interaction_host: std::sync::OnceLock<Arc<crate::tool_interaction_host::SessionToolInteractionHost>>,

    handoff_claim: Mutex<Option<TurnId>>,

    pub(crate) suspended_batch: Mutex<Option<crate::tool_batch::SuspendedBatch>>,

    pub(crate) discovered_tools: Mutex<crate::tool_discovery::DiscoveredTools>,

    pub(crate) suspend_answer: Arc<Mutex<Option<(qaqh_protocol::InteractionId, crate::interaction_ctrl::ResumeAnswer)>>>,

    successor_hook: RwLock<Option<crate::handoff::SuccessorHook>>,

    #[cfg_attr(not(feature = "ptc"), allow(dead_code))]
    pub(crate) ptc_host: crate::ptc_host::SessionPtcHost,

    pub(crate) soft_handoff_sent: std::sync::atomic::AtomicBool,

    #[cfg_attr(not(feature = "ptc"), allow(dead_code))]
    weak_self: std::sync::OnceLock<std::sync::Weak<SessionLoop>>,
}

impl SessionLoop {
    pub fn new(
        session_id: impl Into<String>,
        owner: Arc<SessionOwner>,
        port: Arc<WorkspaceToolPort>,
        spec: ProviderRequestSpec,
        cwd: PathBuf,
    ) -> Arc<Self> {
        let (engine, effects_rx) = TurnEngine::new(session_id.into());
        let lifecycle = owner.lifecycle();
        let loop_ = Arc::new(Self {
            engine,
            runtime: Mutex::new(None),
            owner,
            port,
            lifecycle,
            spec: RwLock::new(spec),
            cwd: RwLock::new(cwd),
            last_occupancy: Mutex::new(None),
            activity_out: RwLock::new(None),
            terminal_port: RwLock::new(None),
            hooks: Arc::new(HooksCell::new()),
            workspace_resolver: RwLock::new(None),
            broker: crate::interaction_broker::InteractionBroker::default(),
            tool_interaction_host: std::sync::OnceLock::new(),
            handoff_claim: Mutex::new(None),
            suspended_batch: Mutex::new(None),
            discovered_tools: Mutex::new(crate::tool_discovery::DiscoveredTools::default()),
            suspend_answer: Arc::new(Mutex::new(None)),
            successor_hook: RwLock::new(None),
            ptc_host: crate::ptc_host::SessionPtcHost::default(),
            soft_handoff_sent: std::sync::atomic::AtomicBool::new(false),
            weak_self: std::sync::OnceLock::new(),
        });

        let _ = loop_.weak_self.set(Arc::downgrade(&loop_));
        let ports: Arc<dyn crate::turn_engine::TurnEnginePorts> = loop_.clone();
        loop_.engine.spawn_driver(ports, effects_rx);
        loop_
    }

    pub fn set_hooks(&self, hooks: Arc<crate::session_hooks::SessionHooks>) {
        self.hooks.set(Arc::clone(&hooks));
        let cwd = self.current_cwd().to_string_lossy().to_string();
        spawn_task(async move {
            hooks
                .observe(
                    qaqh_config_schema::hooks::HookEventName::SessionStart,
                    qaqh_config_schema::hooks::HookPayload::Sparse {
                        source: Some("startup".to_string()),
                        reason: None,
                        trigger: None,
                        agent_type: None,
                    },
                    &cwd,
                    None,
                    None,
                )
                .await;
        });
    }

    pub(crate) fn hooks_ref(&self) -> Option<Arc<crate::session_hooks::SessionHooks>> {
        self.hooks.get()
    }

    pub(crate) fn current_cwd(&self) -> PathBuf {
        read_clone(&self.cwd)
    }

    pub fn session_id(&self) -> &str {
        &self.engine.session_id
    }

    pub fn set_terminal_port(&self, port: TurnTerminalPort) {
        *self
            .terminal_port
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(port);
    }

    pub fn set_activity_out(&self, out: Option<Arc<crate::session_sink::ActivityEmit>>) {
        *self
            .activity_out
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = out;
    }

    pub(crate) fn terminal_port_ref(&self) -> Option<TurnTerminalPort> {
        self.terminal_port
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn set_workspace_resolver(&self, resolver: WorkspaceResolver) {
        *self
            .workspace_resolver
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(resolver);
    }

    pub fn tool_catalog(
        &self,
        mode: ToolMode,
        capabilities: &qaqh_config_schema::provider::ModelCapabilities,
    ) -> qaqh_protocol::ToolCatalog {
        self.port.tool_catalog(mode, capabilities)
    }

    pub(crate) fn effective_workspace(&self) -> PathBuf {
        let current = read_clone(&self.cwd);
        let Some(resolver) = read_clone(&self.workspace_resolver) else {
            return current;
        };
        let Some(resolved) = resolver(&self.engine.session_id) else {
            return current;
        };
        if resolved == current {
            return current;
        }
        self.port.swap_workspace_root(resolved.clone());
        *self
            .cwd
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = resolved.clone();
        log::info!(
            "[loop] {} workspace re-resolved to {} at turn boundary",
            self.engine.session_id,
            resolved.display()
        );
        resolved
    }

    pub fn active_turn(&self) -> Option<String> {
        self.engine.active_turn_name()
    }

    pub fn activity_state(&self) -> ActivityState {
        self.engine.activity_state()
    }

    pub fn waiting_user(&self) -> bool {
        self.broker.waiting_user(&self.engine.session_id)
    }

    pub fn turn_inflight(&self) -> bool {
        self.active_turn().is_some() || self.engine.draining.load(Ordering::Acquire)
    }

    pub fn idle_secs(&self) -> u64 {
        self.engine.idle_secs()
    }

    pub fn pending_inputs(&self) -> usize {
        let queue = self.engine.queued_inputs();
        let steers = self
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map_or(0, |runtime| runtime.steers.len());
        queue + steers
    }

    pub fn abandon(&self) {
        let _ = self.engine.step(LoopInput::Abandon);
        self.engine.draining.store(false, Ordering::Release);

        if let Some(runtime) = self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_ref() {
            let _ = runtime.cancel.send(true);
        }
        self.broker.clear_session(&self.engine.session_id);
        self.engine.touch_activity();
    }

    pub fn send_input(self: &Arc<Self>, input: SessionTurnInput) -> Result<(), LoopError> {
        let merges_into_round = matches!(
            input.input_purpose,
            qaqh_protocol::InputPurpose::Steer | qaqh_protocol::InputPurpose::Interject
        );
        let config = self.turn_config();
        let queued = queued_turn_input_from(&input, config);
        let active_turn = {
            let sm = self.engine.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if sm.is_closed() {
                return Err(LoopError::Closed);
            }
            sm.active_turn.as_ref().map(|active| active.turn_id.clone())
        };
        if let Some(turn_id) = active_turn {
            if merges_into_round {
                let block = owner_input_block(&turn_id, &queued);
                self.owner.queue_block(block)?;
                let mut runtime =
                    self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(runtime) = runtime.as_mut() {
                    runtime.steers.push(queued.text);
                    if let Some(widget) = queued.widget_context {
                        runtime.widget_contexts.push(widget);
                    }
                }
                return Ok(());
            }
            self.engine
                .sm
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .queued_inputs
                .push_back(queued);
            return Ok(());
        }

        let effects = self.engine.step(LoopInput::SendInput(queued));
        if effects.is_empty() {
            return Ok(());
        }
        let trigger = if input.subagent_terminal.is_none() {
            input.inter_agent.clone()
        } else {
            None
        };
        let runtime = crate::turn_runtime::TurnRuntime::new(trigger);
        *self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(runtime);
        // Freeze the tool surface on the first turn so mid-session config reloads
        // cannot mutate declared tool schemas and break the prompt cache prefix.
        let _ = self.port.tool_surface();
        self.engine.touch_activity();
        self.engine.send_effects(effects).map_err(|_| LoopError::Closed)?;
        Ok(())
    }

    pub fn cancel_turn(&self, turn_id: Option<&str>) -> bool {
        {
            let sm = self.engine.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(active) = sm.active_turn.as_ref() else {
                return false;
            };
            if let Some(want) = turn_id
                && want != active.turn_id.as_str()
            {
                return false;
            }
        }
        let input_turn_id = turn_id.map(|text| {
            TurnId::new(text.to_string()).expect("caller-supplied turn id is loop-generated")
        });
        let effects = self.engine.step(LoopInput::CancelTurn { turn_id: input_turn_id });

        if let Some(runtime) = self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_ref() {
            let _ = runtime.cancel.send(true);
        }

        let mut deferred = Vec::new();
        for effect in effects {
            match effect {
                LoopEffect::EmitTurnPhase { turn_id, phase } => {
                    self.owner.queue_turn_phase(turn_id.as_str(), phase);
                }
                LoopEffect::EmitActivity { state, turn_id } => {
                    self.emit_activity(state, turn_id.as_ref());
                }
                other => deferred.push(other),
            }
        }
        let _ = self.engine.effects_tx.send(DriverMsg::Effects(deferred));
        true
    }

    pub async fn truncate_turn(&self, turn_id: &str) -> Result<(), LoopError> {
        self.owner.truncate_from_turn(turn_id).await?;
        self.engine.reset_history_marks();
        *self.handoff_claim.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;

        *self
            .last_occupancy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        Ok(())
    }

    pub fn respond_permission(&self, call_id: &str, answer: PermissionAnswer) -> bool {
        self.broker
            .take_permission(&self.engine.session_id, call_id)
            .map(|sender| sender.send(answer).is_ok())
            .unwrap_or(false)
    }

    pub fn respond_interaction(
        &self,
        interaction_id: &str,
        answers: Vec<(String, Vec<String>)>,
    ) -> bool {
        self.broker
            .take_ask(&self.engine.session_id, interaction_id)
            .map(|sender| sender.send(AskReply::Answers(answers)).is_ok())
            .unwrap_or(false)
    }

    pub(crate) fn set_tool_interaction_host(
        &self,
        host: Arc<crate::tool_interaction_host::SessionToolInteractionHost>,
    ) {
        let _ = self.tool_interaction_host.set(host);
    }

    pub fn dismiss_ask(&self, interaction_id: &str) {
        if let Some(sender) = self.broker.take_ask(&self.engine.session_id, interaction_id) {
            let _ = sender.send(AskReply::Dismissed);
        } else if let Some(host) = self.tool_interaction_host.get() {
            host.cancel_auth(interaction_id);
        }
    }

    pub(crate) fn claim_handoff(&self, turn_id: &TurnId) -> bool {
        let mut claim = self.handoff_claim.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if claim.as_ref() == Some(turn_id) {
            return false;
        }
        *claim = Some(turn_id.clone());
        true
    }

    pub(crate) fn release_handoff(&self, turn_id: &TurnId) {
        let mut claim = self.handoff_claim.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if claim.as_ref() == Some(turn_id) {
            *claim = None;
        }
    }

    pub fn set_successor_hook(&self, hook: crate::handoff::SuccessorHook) {
        *self
            .successor_hook
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(hook);
    }

    pub(crate) fn emit_successor(&self, metadata: crate::handoff::SuccessorMetadata) {
        let hook = read_clone(&self.successor_hook);
        if let Some(hook) = hook {
            hook(metadata);
        }
    }

    pub fn is_tool_surface_frozen(&self) -> bool {
        self.port.is_surface_frozen()
    }

    #[cfg_attr(not(feature = "ptc"), allow(dead_code))]
    pub(crate) fn weak_ref(&self) -> Option<Arc<SessionLoop>> {
        self.weak_self.get().and_then(std::sync::Weak::upgrade)
    }

    pub(crate) fn snapshot_session_approvals(
        &self,
    ) -> crate::tool_job::SessionApprovalStore {
        self.port.snapshot_session_approvals()
    }

    pub fn reload_runtime(
        &self,
        tool_mode: &str,
        mut spec: ProviderRequestSpec,
        mut policy: crate::tool_job::ToolPolicySnapshot,
        allowed_tools: Vec<String>,
        global_allowed_tools: Option<Vec<String>>,
    ) {
        *self
            .cwd
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy.workspace_root.clone();
        // 会话级信任目录（「本对话允许此文件夹」）不落盘：换快照时必须继承，
        // 否则任何配置变更都会把它清掉。
        let session_trusted = self.port.trusted_dirs();
        policy.inherit_trusted_dirs(&session_trusted);
        // Update policy before rebuilding defs so filter_defs_for_sandbox reads
        // the new sandbox_spec.enabled rather than lagging one reload behind.
        self.port.update_policy(policy);
        if self.port.is_surface_frozen() {
            let prev = self.current_spec();
            spec.tools = prev.tools;
            spec.ptc_instructions = prev.ptc_instructions;
        } else {
            let tools = self.port.update_tool_allowlists_for_mode(
                tool_mode,
                allowed_tools,
                global_allowed_tools,
            );
            spec.tools = (!tools.is_empty()).then_some(tools);
            spec.ptc_instructions = self.port.ptc_instructions(tool_mode);

            crate::handoff::ensure_declared(&mut spec.tools);

            let (title, source) = self.owner.title_state();
            if crate::session_title::should_declare(title.as_deref(), source.as_deref()) {
                crate::session_title::ensure_declared(&mut spec.tools);
            }
        }
        *self
            .spec
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = spec;
    }

    pub async fn shutdown(self: Arc<Self>) {
        if let Some(hooks) = self.hooks_ref() {
            let cwd = self.current_cwd().to_string_lossy().to_string();
            hooks
                .observe(
                    qaqh_config_schema::hooks::HookEventName::SessionEnd,
                    qaqh_config_schema::hooks::HookPayload::Sparse {
                        source: None,
                        reason: Some("shutdown".to_string()),
                        trigger: None,
                        agent_type: None,
                    },
                    &cwd,
                    None,
                    None,
                )
                .await;
        }
        self.abandon();
        self.engine.shutdown().await;
    }

    #[cfg(test)]
    pub(crate) async fn assemble_context(&self) -> Result<Vec<qaqh_llm::model::Message>, LoopError> {
        let active = self.owner.load_active_context().await?;
        Ok(crate::context_manager::hydrate_context_messages(&self.engine.session_id, active))
    }

    pub(crate) fn turn_config(&self) -> TurnConfig {
        let spec = self.current_spec();
        TurnConfig {
            context_window: spec.context_window,
            auto_compact_threshold: spec.auto_compact_threshold,
        }
    }

    pub(crate) fn current_spec(&self) -> ProviderRequestSpec {
        self.spec
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn last_context(&self) -> Option<crate::context_usage::ContextUsage> {
        self.last_occupancy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn test_pending_slot_counts(&self) -> (usize, usize, usize) {
        crate::interaction_ctrl::pending_slot_counts(self)
    }

}

#[cfg(test)]
mod reload_runtime_tests {
    use super::*;

    fn test_spec() -> ProviderRequestSpec {
        ProviderRequestSpec::new(
            qaqh_llm::ProviderConfig::chat(
                "http://127.0.0.1:9",
                "k",
                "m",
                None,
                None,
                qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
                qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
                false,
                None,
            ),
            1024,
        )
    }

    fn policy_with_sandbox(root: &std::path::Path, sandbox_enabled: bool) -> crate::tool_job::ToolPolicySnapshot {
        let mut policy = crate::tool_job::ToolPolicySnapshot::workspace_write(root);
        policy.sandbox_spec = qaqh_tools::workspace::tool_api::SandboxSpec::for_permission(
            root.to_path_buf(),
            qaqh_tools::workspace::PermissionLevel::WorkspaceWrite,
            sandbox_enabled,
        );
        policy
    }

    fn exec_has_escalate_reason(spec: &ProviderRequestSpec) -> bool {
        spec.tools
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .find(|def| def.function.name == "exec_command")
            .and_then(|def| def.function.parameters.get("properties"))
            .and_then(|props| props.get("escalate_reason"))
            .is_some()
    }

    async fn spawn_test_loop(
        session_id: &str,
        sandbox_enabled: bool,
    ) -> (tempfile::TempDir, Arc<SessionLoop>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let owners = qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db");
        let owner = owners
            .create_session(qaqh_session::db::sessions::NewSession {
                session_id: session_id.into(),
                parent_session_id: None,
                title: "reload-test".into(),
                title_source: Some("user".into()),
                cwd: None,
                model: None,
                tool_mode: None,
                model_selection: None,
                custom_tools: None,
                frozen_annotation: None,
                ephemeral: false,
                backend_kind: "native".into(),
                acp_agent_id: None,
            })
            .await
            .expect("create session");
        let surface = crate::tool_registration::build_session_tool_surface(
            Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default()),
            Vec::new(),
        );
        let policy = policy_with_sandbox(dir.path(), sandbox_enabled);
        let port = Arc::new(WorkspaceToolPort::new(
            session_id,
            surface.manager,
            policy.clone(),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));
        port.install_native_registry(surface.registry);
        let mut spec = test_spec();
        let mut defs = port.update_tool_allowlists_for_mode("", Vec::new(), None);
        crate::tool_surface::filter_defs_for_sandbox(&mut defs, sandbox_enabled);
        spec.tools = Some(defs);
        let loop_ = SessionLoop::new(session_id, owner, port, spec, dir.path().to_path_buf());
        (dir, loop_)
    }

    #[tokio::test]
    async fn reload_runtime_applies_new_sandbox_policy_before_rebuilding_exec_schema() {
        let (dir, loop_) = spawn_test_loop("SES-RELOAD-ORDER", false).await;
        assert!(!exec_has_escalate_reason(&loop_.current_spec()));

        loop_.reload_runtime(
            "",
            test_spec(),
            policy_with_sandbox(dir.path(), true),
            Vec::new(),
            None,
        );
        assert!(
            exec_has_escalate_reason(&loop_.current_spec()),
            "false->true reload must expose escalate_reason immediately"
        );

        loop_.reload_runtime(
            "",
            test_spec(),
            policy_with_sandbox(dir.path(), false),
            Vec::new(),
            None,
        );
        assert!(
            !exec_has_escalate_reason(&loop_.current_spec()),
            "true->false reload must hide escalate_reason immediately"
        );
        loop_.shutdown().await;
    }

    #[tokio::test]
    async fn reload_runtime_keeps_session_trusted_dirs() {
        let (dir, loop_) = spawn_test_loop("SES-RELOAD-TRUST", true).await;
        let trusted = dir.path().join("session-trusted");
        std::fs::create_dir_all(&trusted).expect("create trusted dir");
        loop_.port.trust_dir(trusted.clone());
        assert!(loop_.port.trusted_dirs().contains(&trusted));

        loop_.reload_runtime(
            "",
            test_spec(),
            policy_with_sandbox(dir.path(), true),
            Vec::new(),
            None,
        );
        assert!(
            loop_.port.trusted_dirs().contains(&trusted),
            "a config reload must not drop session-scoped folder trust"
        );
        assert!(
            loop_.port.sandbox_spec().writable_roots.contains(&trusted),
            "the inherited trust must stay writable for exec"
        );
        loop_.shutdown().await;
    }

    #[tokio::test]
    async fn send_input_freezes_tool_surface_against_mid_session_reload() {
        let (dir, loop_) = spawn_test_loop("SES-RELOAD-FREEZE", false).await;
        let before = serde_json::to_value(&loop_.current_spec().tools).expect("serialize before");
        assert!(!loop_.is_tool_surface_frozen());
        assert!(!exec_has_escalate_reason(&loop_.current_spec()));

        loop_
            .send_input(SessionTurnInput {
                text: "hello".to_string(),
                message_id: Some("in-hello".to_string()),
                ..Default::default()
            })
            .expect("send first input");
        assert!(
            loop_.is_tool_surface_frozen(),
            "first turn must freeze the tool surface"
        );

        loop_.reload_runtime(
            "",
            test_spec(),
            policy_with_sandbox(dir.path(), true),
            Vec::new(),
            None,
        );
        let after = serde_json::to_value(&loop_.current_spec().tools).expect("serialize after");
        assert_eq!(
            after,
            before,
            "mid-session reload must preserve frozen tool schemas verbatim"
        );
        assert!(!exec_has_escalate_reason(&loop_.current_spec()));
        loop_.shutdown().await;
    }
}
