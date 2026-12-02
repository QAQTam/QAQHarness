#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::VecDeque;
use std::sync::Weak;

use tokio::sync::mpsc;

use super::effect::LoopEffect;
use super::engine::TurnEngine;
use super::input::LoopInput;
use super::ports::{DriverMsg, Next, TurnEnginePorts};

pub(crate) async fn run_driver(
    engine: Weak<TurnEngine>,
    ports: Weak<dyn TurnEnginePorts>,
    mut rx: mpsc::UnboundedReceiver<DriverMsg>,
) {
    while let Some(msg) = rx.recv().await {
        let Some(engine) = engine.upgrade() else {
            break;
        };
        let Some(ports) = ports.upgrade() else {
            break;
        };
        match msg {
            DriverMsg::Effects(effects) => execute_effects(&engine, ports.as_ref(), effects).await,
            DriverMsg::Shutdown => break,
        }
    }
}

async fn execute_effects(
    engine: &TurnEngine,
    ports: &dyn TurnEnginePorts,
    effects: Vec<LoopEffect>,
) {
    let mut queue: VecDeque<LoopEffect> = effects.into();
    while let Some(effect) = queue.pop_front() {
        match effect {
            LoopEffect::PersistStartTurn { turn_id, input_id } => {
                match ports.start_turn(&turn_id, &input_id).await {
                    Next::Input(input) => feed(engine, &mut queue, input),
                    Next::FailTurn(code, message) => ports.fail_turn(&turn_id, &code, &message).await,
                    Next::Abort => {
                        ports.abort_pending_start();
                        Box::pin(drain_next(engine, ports)).await;
                    }
                    Next::None => {}
                }
            }
            LoopEffect::EmitActivity { state, turn_id } => ports.emit_activity(state, turn_id.as_ref()),
            LoopEffect::EmitTurnPhase { turn_id, phase } => ports.turn_phase(&turn_id, phase),
            LoopEffect::CallProvider { turn_id, round } => {
                match ports.call_provider(&turn_id, round).await {
                    Next::Input(input) => feed(engine, &mut queue, input),
                    Next::FailTurn(code, message) => ports.fail_turn(&turn_id, &code, &message).await,
                    Next::Abort | Next::None => {}
                }
            }
            LoopEffect::ExecuteToolBatch { turn_id, uses } => {
                match ports.execute_tool_batch(&turn_id, uses).await {
                    Next::Input(input) => feed(engine, &mut queue, input),
                    Next::FailTurn(code, message) => ports.fail_turn(&turn_id, &code, &message).await,
                    Next::Abort | Next::None => {}
                }
            }
            LoopEffect::RequestInteraction { interaction_id, call_id } => {
                ports.request_interaction(interaction_id, call_id);
            }
            LoopEffect::FoldModelToolOutputs => {
                if let Some(turn_id) = engine.active_turn_id() {
                    ports.fold_model_tool_outputs(&turn_id).await;
                }
            }
            LoopEffect::FinishTurn { turn_id, terminal, usage } => {
                ports.finish_turn(&turn_id, terminal, usage).await;
            }
            LoopEffect::ScheduleNextQueuedTurn => {
                for effect in ports.start_next_queued_turn() {
                    queue.push_back(effect);
                }
            }
        }
    }
}

fn feed(engine: &TurnEngine, queue: &mut VecDeque<LoopEffect>, input: LoopInput) {
    for effect in engine.step(input) {
        queue.push_back(effect);
    }
}

pub(crate) async fn drain_next(engine: &TurnEngine, ports: &dyn TurnEnginePorts) {
    let effects = ports.start_next_queued_turn();
    if !effects.is_empty() {
        execute_effects(engine, ports, effects).await;
    }
}
