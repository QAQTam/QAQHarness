//! 状态机输入词表（spec §1.1 逐字冻结）。
//!
//! 输入是纯数据：同步控制面（send_input/cancel_turn/abandon）与异步完成
//! （provider 轮次、工具批次、交互应答）都折叠成同一张词表交给
//! [`crate::loop_sm::reducer::step`]。

use super::state::QueuedTurnInput;
use qaqh_core_vocab::{
    AssistantBlockKind, BlockId, InputId, InteractionId, PermissionDecisionKind, ProviderFinish,
    ToolCallId, TurnId, UsageInfo,
};

/// 一条已声明的工具调用（provider 终态响应携带的 ToolUse 投影）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredToolUse {
    pub call_id: ToolCallId,
    pub tool_name: String,
    pub input: serde_json::Value,
}

/// 单个工具调用的批次结算投影（模型回传口径）。
///
/// 落库/事件流的真实结算（`ToolSettlement`）由工具执行器经 `SessionSink`
/// 完成；这里只携带状态机决策需要的最小事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettledToolOutcome {
    pub call_id: ToolCallId,
    pub tool_name: String,
    /// 模型回传成败（决定写失败短路）。
    pub ok: bool,
    /// 模型可见文本（`project_model` / `project_model_failure().model_text()` 口径）。
    pub model_text: String,
}

/// 回合循环输入（spec §1.1 逐字冻结）。
#[derive(Debug, Clone)]
pub enum LoopInput {
    SendInput(QueuedTurnInput),
    CancelTurn { turn_id: Option<TurnId> },
    TurnStarted { turn_id: TurnId, input_id: InputId },
    ProviderDelta { block_id: BlockId, kind: AssistantBlockKind, text: String },
    ProviderCompleted {
        round: u32,
        finish: ProviderFinish,
        usage: Option<UsageInfo>,
        tool_uses: Vec<DeclaredToolUse>,
    },
    ProviderFailed { round: u32, retryable: bool, message: String },
    ToolBatchSettled { round: u32, results: Vec<SettledToolOutcome>, handed_off: bool },
    InteractionAnswered { interaction_id: InteractionId, decision: PermissionDecisionKind },
    Abandon,
}
