#![cfg_attr(not(test), forbid(unsafe_code))]

pub mod driver;
pub mod effect;
pub mod engine;
pub mod input;
pub mod ports;
pub mod reducer;
pub mod state;

#[cfg(test)]
mod tests;

pub use effect::LoopEffect;
pub use engine::TurnEngine;
pub use input::{DeclaredToolUse, LoopInput, SettledToolOutcome};
pub use ports::{DriverMsg, Next, TurnEnginePorts};
pub use state::{ActiveTurnState, LoopPhase, LoopState, QueuedTurnInput, TurnConfig};
