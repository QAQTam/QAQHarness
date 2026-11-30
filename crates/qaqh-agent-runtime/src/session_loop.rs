use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use qaqh_core_vocab::{ActivityState, ToolMode, TurnId};
use qaqh_session::owner::SessionOwner;
use tokio::sync::mpsc;

use crate::loop_driver::{TurnRuntime, run_driver};
use crate::ports::DriverMsg;
use crate::turn_engine::{LoopEffect, LoopInput, LoopState, QueuedTurnInput, TurnConfig};
pub use crate::ports::PermissionAnswer;
use crate::ports::{AskReply, HooksCell};
use crate::ports::SessionSink as _;
use crate::provider_job::ProviderRequestSpec;
pub use crate::session_input::InterAgentDelivery;
use crate::session_input::{
    SessionTurnInput, owner_input_block, queued_turn_input_from, unix_now_ms,
};
use crate::tool_job::WorkspaceToolPort;

pub use crate::ports::{LoopError, TurnTerminalNotice, TurnTerminalPort, WorkspaceResolver};
pub(crate) use crate::ports::{read_clone, spawn_task};

pub(crate) const MAX_TURN_RETRIES: u32 = 1;

pub struct SessionLoop {
    pub(crate) session_id: String,
    pub(crate) owner: Arc<SessionOwner>,
    pub(crate) port: Arc<WorkspaceToolPort>,
    pub(crate) lifecycle: qaqh_session::owner::ToolLifecycle,
    spec: RwLock<ProviderRequestSpec>,
    cwd: RwLock<PathBuf>,

    pub(crate) sm: Mutex<LoopState>,

    pub(crate) runtime: Mutex<Option<TurnRuntime>>,

    pub(crate) effects_tx: mpsc::UnboundedSender<DriverMsg>,

    pub(crate) driver: Mutex<Option<tokio::task::JoinHandle<()>>>,

    pub(crate) last_occupancy: Mutex<Option<qaqh_types::ContextUsage>>,

    last_activity_ms: AtomicU64,

    pub(crate) draining: AtomicBool,

    pub(crate) activity_out: RwLock<Option<Arc<crate::session_sink::ActivityEmit>>>,

    terminal_port: RwLock<Option<TurnTerminalPort>>,

    pub(crate) hooks: Arc<HooksCell>,

    workspace_resolver: RwLock<Option<WorkspaceResolver>>,

    pub(crate) permissions: Mutex<HashMap<String, tokio::sync::oneshot::Sender<PermissionAnswer>>>,
    pub(crate) asks: Mutex<HashMap<String, tokio::sync::oneshot::Sender<AskReply>>>,

    pub(crate) pending_interactions: Mutex<Vec<qaqh_core_vocab::InteractionId>>,
}

impl SessionLoop {
    pub fn new(
        session_id: impl Into<String>,
        owner: Arc<SessionOwner>,
        port: Arc<WorkspaceToolPort>,
        spec: ProviderRequestSpec,
        cwd: PathBuf,
    ) -> Arc<Self> {
        let (effects_tx, effects_rx) = mpsc::unbounded_channel();
        let lifecycle = owner.lifecycle();
        let loop_ = Arc::new(Self {
            session_id: session_id.into(),
            owner,
            port,
            lifecycle,
            spec: RwLock::new(spec),
            cwd: RwLock::new(cwd),
            sm: Mutex::new(LoopState::new()),
            runtime: Mutex::new(None),
            last_occupancy: Mutex::new(None),
            effects_tx,
            driver: Mutex::new(None),
            last_activity_ms: AtomicU64::new(unix_now_ms().max(0) as u64),
            draining: AtomicBool::new(false),
            activity_out: RwLock::new(None),
            terminal_port: RwLock::new(None),
            hooks: Arc::new(HooksCell::new()),
            workspace_resolver: RwLock::new(None),
            permissions: Mutex::new(HashMap::new()),
            asks: Mutex::new(HashMap::new()),
            pending_interactions: Mutex::new(Vec::new()),
        });

        let weak = Arc::downgrade(&loop_);
        let driver = spawn_task(async move {
            run_driver(weak, effects_rx).await;
        });
        *loop_.driver.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(driver);
        loop_
    }

    pub fn set_hooks(&self, hooks: Arc<crate::session_hooks::SessionHooks>) {
        self.hooks.set(Arc::clone(&hooks));
        let cwd = self.current_cwd().to_string_lossy().to_string();
        spawn_task(async move {
            hooks
                .observe(
                    qaqh_hooks::HookEventName::SessionStart,
                    qaqh_hooks::HookPayload::Sparse {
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
        &self.session_id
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
        capabilities: &qaqh_types::ModelCapabilities,
    ) -> qaqh_core_vocab::ToolCatalog {
        self.port.tool_catalog(mode, capabilities)
    }

    pub(crate) fn effective_workspace(&self) -> PathBuf {
        let current = read_clone(&self.cwd);
        let Some(resolver) = read_clone(&self.workspace_resolver) else {
            return current;
        };
        let Some(resolved) = resolver(&self.session_id) else {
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
            self.session_id,
            resolved.display()
        );
        resolved
    }

    pub fn active_turn(&self) -> Option<String> {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active_turn
            .as_ref()
            .map(|active| active.turn_id.as_str().to_string())
    }

    pub fn activity_state(&self) -> ActivityState {
        if self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active_turn
            .is_some()
        {
            ActivityState::Running
        } else {
            ActivityState::Idle
        }
    }

    pub fn waiting_user(&self) -> bool {
        !self.permissions.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_empty()
            || !self.asks.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_empty()
    }

    pub fn turn_inflight(&self) -> bool {
        self.active_turn().is_some() || self.draining.load(Ordering::Acquire)
    }

    pub fn idle_secs(&self) -> u64 {
        let last = self.last_activity_ms.load(Ordering::Acquire) as i64;
        let delta = unix_now_ms() - last;
        u64::try_from(delta).unwrap_or(0) / 1000
    }

    pub fn pending_inputs(&self) -> usize {
        let queue = self
            .sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .queued_inputs
            .len();
        let steers = self
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map_or(0, |runtime| runtime.steers.len());
        queue + steers
    }

    pub fn abandon(&self) {
        let effects = {
            let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            self.draining.store(false, Ordering::Release);
            turn_step(&mut sm, LoopInput::Abandon)
        };

        if let Some(runtime) = self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_ref() {
            let _ = runtime.cancel.send(true);
        }
        self.permissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.asks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.pending_interactions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.last_activity_ms
            .store(unix_now_ms().max(0) as u64, Ordering::Release);
        let _ = effects;
    }

    pub fn send_input(self: &Arc<Self>, input: SessionTurnInput) -> Result<(), LoopError> {
        let merges_into_round = matches!(
            input.input_purpose,
            qaqh_ringing_v3::InputPurpose::Steer | qaqh_ringing_v3::InputPurpose::Interject
        );
        let config = self.turn_config();
        let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if sm.is_closed() {
            return Err(LoopError::Closed);
        }
        let queued = queued_turn_input_from(&input, config);
        if sm.active_turn.is_some() {
            if merges_into_round {
                let turn_id = sm
                    .active_turn
                    .as_ref()
                    .map(|active| active.turn_id.clone())
                    .expect("active turn checked above");
                drop(sm);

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
            sm.queued_inputs.push_back(queued);
            return Ok(());
        }

        let effects = turn_step(&mut sm, LoopInput::SendInput(queued));
        drop(sm);

        if effects.is_empty() {
            return Ok(());
        }
        let trigger = if input.subagent_terminal.is_none() {
            input.inter_agent.clone()
        } else {
            None
        };
        let runtime = TurnRuntime::new(trigger);
        *self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(runtime);
        self.last_activity_ms
            .store(unix_now_ms().max(0) as u64, Ordering::Release);
        let _ = self
            .effects_tx
            .send(DriverMsg::Effects(effects))
            .map_err(|_| LoopError::Closed);
        Ok(())
    }

    pub fn cancel_turn(&self, turn_id: Option<&str>) -> bool {
        let effects = {
            let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(active) = sm.active_turn.as_ref() else {
                return false;
            };
            if let Some(want) = turn_id
                && want != active.turn_id.as_str()
            {
                return false;
            }
            let input_turn_id = turn_id.map(|text| {
                TurnId::new(text.to_string()).expect("caller-supplied turn id is loop-generated")
            });
            turn_step(&mut sm, LoopInput::CancelTurn { turn_id: input_turn_id })
        };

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
        let _ = self.effects_tx.send(DriverMsg::Effects(deferred));
        true
    }

    pub async fn truncate_turn(&self, turn_id: &str) -> Result<(), LoopError> {

        self.owner.truncate_from_turn(turn_id).await?;
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .reset_history_marks();

        *self
            .last_occupancy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        Ok(())
    }

    pub fn respond_permission(&self, call_id: &str, answer: PermissionAnswer) -> bool {
        let sender = self
            .permissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(call_id);
        sender
            .map(|sender| sender.send(answer).is_ok())
            .unwrap_or(false)
    }

    pub fn respond_interaction(
        &self,
        interaction_id: &str,
        answers: Vec<(String, Vec<String>)>,
    ) -> bool {
        let sender = self
            .asks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(interaction_id);
        sender
            .map(|sender| sender.send(AskReply::Answers(answers)).is_ok())
            .unwrap_or(false)
    }

    pub fn dismiss_ask(&self, interaction_id: &str) {
        if let Some(sender) = self
            .asks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(interaction_id)
        {
            let _ = sender.send(AskReply::Dismissed);
        }
    }

    pub fn is_tool_surface_frozen(&self) -> bool {
        self.port.is_surface_frozen()
    }

    pub fn reload_runtime(
        &self,
        mut spec: ProviderRequestSpec,
        policy: crate::tool_job::ToolPolicySnapshot,
        allowed_tools: Vec<String>,
        global_allowed_tools: Option<Vec<String>>,
    ) {
        let tools = self
            .port
            .update_tool_allowlists(allowed_tools, global_allowed_tools);
        spec.tools = (!tools.is_empty()).then_some(tools);

        crate::handoff::ensure_declared(&mut spec.tools);

        if policy.sandbox == qaqh_workspace::tool_api::SandboxMode::Main {
            let (title, source) = self.owner.title_state();
            if crate::session_title::should_declare(title.as_deref(), source.as_deref()) {
                crate::session_title::ensure_declared(&mut spec.tools);
            }
        }
        *self
            .cwd
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy.workspace_root.clone();
        self.port.update_policy(policy);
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
                    qaqh_hooks::HookEventName::SessionEnd,
                    qaqh_hooks::HookPayload::Sparse {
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
        let _ = self.effects_tx.send(DriverMsg::Shutdown);
        let driver = self
            .driver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(driver) = driver {
            let _ = driver.await;
        }
    }

    #[cfg(test)]
    pub(crate) async fn assemble_context(&self) -> Result<Vec<qaqh_types::Message>, LoopError> {
        let snapshot = self.owner.snapshot().await?;
        Ok(crate::session_input::assemble_messages(&self.session_id, &snapshot))
    }

    pub(crate) fn turn_config(&self) -> TurnConfig {
        let spec = self.current_spec();
        TurnConfig {
            context_window: spec.context_window,
            auto_compact_threshold: spec.auto_compact_threshold,
            max_turn_retries: MAX_TURN_RETRIES,
        }
    }

    pub(crate) fn current_spec(&self) -> ProviderRequestSpec {
        self.spec
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn last_context(&self) -> Option<qaqh_types::ContextUsage> {
        self.last_occupancy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn touch_activity(&self) {
        self.last_activity_ms
            .store(unix_now_ms().max(0) as u64, Ordering::Release);
    }

    pub(crate) fn pop_queued_input(&self) -> Option<QueuedTurnInput> {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .queued_inputs
            .pop_front()
    }

    #[cfg(test)]
    pub(crate) fn test_pending_slot_counts(&self) -> (usize, usize, usize) {
        crate::interaction_ctrl::pending_slot_counts(self)
    }

    pub(crate) fn step_sm(&self, input: LoopInput) -> Vec<LoopEffect> {
        let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        turn_step(&mut sm, input)
    }
}

pub(crate) fn turn_step(state: &mut LoopState, input: LoopInput) -> Vec<LoopEffect> {
    crate::turn_engine::reducer::step(state, input)
}
