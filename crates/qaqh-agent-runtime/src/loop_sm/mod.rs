//! 纯内存 Effect 状态机（spec §1.1）：零 tokio / 零磁盘 / 零网络。
//!
//! - [`state`]：回合循环的纯数据状态；
//! - [`input`] / [`effect`]：输入与效果词表（冻结）；
//! - [`reducer`]：唯一转移函数 `step(&mut LoopState, LoopInput) -> Vec<LoopEffect>`；
//! - `tests`：表驱动验收（spec §4.1 四条 + 预留转移覆盖）。
//!
//! 异步资源（取消 watch、provider 任务、交互 oneshot、owner 落库）全部由
//! 薄驱动器（`loop_driver.rs`）持有；状态机只做确定性决策。

pub mod effect;
pub mod input;
pub mod reducer;
pub mod state;

#[cfg(test)]
mod tests;

pub use effect::LoopEffect;
pub use input::{DeclaredToolUse, LoopInput, SettledToolOutcome};
pub use state::{ActiveTurnState, LoopPhase, LoopState, QueuedTurnInput, TurnConfig};

pub use reducer::step;
