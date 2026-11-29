//! 状态机效果词表（spec §1.1 逐字冻结）。
//!
//! 效果是驱动器的待办清单：状态机只决定「做什么、何时做」，请求体组装
//! （历史 + 系统提示 + steer 合并）、持久化、事件流都在驱动器执行点完成。

use qaqh_core_vocab::{
    ActivityState, InputId, InteractionId, ToolCallId, TurnId, TurnPhase, TurnTerminal, UsageInfo,
};
use qaqh_types::Message;

use super::input::DeclaredToolUse;

/// 回合循环效果（spec §1.1 逐字冻结）。
#[derive(Debug, Clone)]
pub enum LoopEffect {
    PersistStartTurn { turn_id: TurnId, input_id: InputId },
    EmitActivity { state: ActivityState, turn_id: Option<TurnId> },
    EmitTurnPhase { turn_id: TurnId, phase: TurnPhase },
    CallProvider { turn_id: TurnId, round: u32, messages: Vec<Message> },
    ExecuteToolBatch { turn_id: TurnId, uses: Vec<DeclaredToolUse> },
    RequestInteraction { interaction_id: InteractionId, call_id: ToolCallId },
    FoldModelToolOutputs,
    FinishTurn { turn_id: TurnId, terminal: TurnTerminal, usage: Option<UsageInfo> },
    ScheduleNextQueuedTurn,
}
