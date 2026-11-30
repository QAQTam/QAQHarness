use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use qaqh_core_vocab::{ActivityState, TurnId};
use tokio::sync::mpsc;

use crate::ports::spawn_task;
use crate::session_input::unix_now_ms;

use super::driver::run_driver;
use super::effect::LoopEffect;
use super::input::LoopInput;
use super::ports::{DriverMsg, TurnEnginePorts};
use super::reducer;
use super::state::{LoopState, QueuedTurnInput, TurnRuntime};

pub struct TurnEngine {
    pub(crate) session_id: String,
    pub(crate) sm: Mutex<LoopState>,
    pub(crate) runtime: Mutex<Option<TurnRuntime>>,
    pub(crate) effects_tx: mpsc::UnboundedSender<DriverMsg>,
    pub(crate) driver: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub(crate) draining: AtomicBool,
    pub(crate) last_activity_ms: AtomicU64,
}

impl TurnEngine {
    pub(crate) fn new(session_id: String) -> (Arc<Self>, mpsc::UnboundedReceiver<DriverMsg>) {
        let (effects_tx, effects_rx) = mpsc::unbounded_channel();
        let engine = Arc::new(Self {
            session_id,
            sm: Mutex::new(LoopState::new()),
            runtime: Mutex::new(None),
            effects_tx,
            driver: Mutex::new(None),
            draining: AtomicBool::new(false),
            last_activity_ms: AtomicU64::new(unix_now_ms().max(0) as u64),
        });
        (engine, effects_rx)
    }

    pub(crate) fn spawn_driver(self: &Arc<Self>, ports: Arc<dyn TurnEnginePorts>, rx: mpsc::UnboundedReceiver<DriverMsg>) {
        let weak = Arc::downgrade(self);
        let ports = Arc::downgrade(&ports);
        let driver = spawn_task(async move {
            run_driver(weak, ports, rx).await;
        });
        *self.driver.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(driver);
    }

    pub(crate) fn step(&self, input: LoopInput) -> Vec<LoopEffect> {
        let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        reducer::step(&mut sm, input)
    }

    pub(crate) fn active_turn_id(&self) -> Option<TurnId> {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active_turn
            .as_ref()
            .map(|active| active.turn_id.clone())
    }

    pub(crate) fn active_turn_name(&self) -> Option<String> {
        self.active_turn_id().map(|turn| turn.as_str().to_string())
    }

    pub(crate) fn activity_state(&self) -> ActivityState {
        if self.active_turn_id().is_some() {
            ActivityState::Running
        } else {
            ActivityState::Idle
        }
    }

    pub(crate) fn queued_inputs(&self) -> usize {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .queued_inputs
            .len()
    }

    pub(crate) fn pop_queued_input(&self) -> Option<QueuedTurnInput> {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .queued_inputs
            .pop_front()
    }

    pub(crate) fn abort_pending_start(&self) {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .abort_pending_start();
    }

    pub(crate) fn clear_active(&self, turn_id: &TurnId) -> bool {
        let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let queued = !sm.queued_inputs.is_empty();
        sm.clear_active(turn_id);
        queued
    }

    pub(crate) fn seal_closed(&self) {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .seal_closed();
    }

    pub(crate) fn reset_history_marks(&self) {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .reset_history_marks();
    }

    pub(crate) fn observe_occupancy(&self, context: Option<qaqh_types::ContextUsage>) {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .observe_occupancy(context);
    }

    pub(crate) fn enter_awaiting_interaction(
        &self,
        interaction_id: qaqh_core_vocab::InteractionId,
        call_id: qaqh_core_vocab::ToolCallId,
    ) -> Option<TurnId> {
        let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.enter_awaiting_interaction(interaction_id, call_id);
        sm.active_turn.as_ref().map(|active| active.turn_id.clone())
    }

    pub(crate) fn exit_awaiting_interaction(&self) -> (Option<TurnId>, bool) {
        let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.exit_awaiting_interaction();
        let cancel_requested = sm
            .active_turn
            .as_ref()
            .is_some_and(|active| active.cancel_requested);
        (sm.active_turn.as_ref().map(|active| active.turn_id.clone()), !cancel_requested)
    }

    pub(crate) fn claim_handoff(&self, turn_id: &TurnId) -> bool {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .claim_handoff(turn_id)
    }

    pub(crate) fn release_handoff(&self, turn_id: &TurnId) {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .release_handoff(turn_id);
    }

    pub(crate) fn touch_activity(&self) {
        self.last_activity_ms
            .store(unix_now_ms().max(0) as u64, Ordering::Release);
    }

    pub(crate) fn idle_secs(&self) -> u64 {
        let last = self.last_activity_ms.load(Ordering::Acquire) as i64;
        let delta = unix_now_ms() - last;
        u64::try_from(delta).unwrap_or(0) / 1000
    }

    pub(crate) fn send_effects(&self, effects: Vec<LoopEffect>) -> Result<(), ()> {
        self.effects_tx.send(DriverMsg::Effects(effects)).map_err(|_| ())
    }

    pub(crate) async fn shutdown(&self) {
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
}