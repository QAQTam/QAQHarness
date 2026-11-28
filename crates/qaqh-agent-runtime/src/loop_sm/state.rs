//! 纯内存回合循环状态机的状态形状（spec §1.1 逐字冻结）。
//!
//! 本模块与 [`crate::loop_sm::reducer`] 一样是零 tokio / 零磁盘 / 零网络的
//! 纯数据层：所有字段都是可克隆的值，不持有任何 I/O 资源。异步资源（取消
//! watch、provider 任务、交互 oneshot）由驱动器（`loop_driver.rs`）持有。

use std::collections::VecDeque;

use qaqh_core_vocab::{InputId, InteractionId, ToolCallId, TurnId, UsageInfo};
use qaqh_ringing_v3::{InputPurpose, SubagentTerminalView};

use crate::session_input::InterAgentEnvelope;

/// 回合循环所处阶段（spec §1.1 冻结词表）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LoopPhase {
    /// 空闲（无回合在飞）。
    #[default]
    Idle,
    RequestingProvider { round: u32 },
    Streaming { round: u32, block_id: qaqh_core_vocab::BlockId },
    ExecutingToolBatch { round: u32 },
    AwaitingInteraction {
        interaction_id: qaqh_core_vocab::InteractionId,
        call_id: qaqh_core_vocab::ToolCallId,
    },
    FoldingForHandoff { round: u32 },
    Closed,
}

/// 活跃回合的纯内存状态。`pending_input` 在 `PersistStartTurn` 执行点被驱动器
/// 取走用于落块与组装；其余字段由 reducer 在转移中维护。
#[derive(Debug, Clone)]
pub struct ActiveTurnState {
    pub turn_id: TurnId,
    pub input_id: InputId,
    /// 触发本回合的排队输入（含 spec 快照）。
    pub pending_input: QueuedTurnInput,
    /// 当前 provider 轮次（每次 CallProvider 递增）。
    pub round: u32,
    /// turn 级重发预算（同 [`crate::session_loop::MAX_TURN_RETRIES`] 口径）。
    pub retry_budget: u32,
    /// 取消已请求：下一次完成型输入一律落 `Cancelled` 终态。
    pub cancel_requested: bool,
    /// 本回合已折叠过一次（第二次压力直接判死）。
    pub folded_this_turn: bool,
    /// 终态已裁决：后续完成型输入不再产生效果（驱动器排水窗口内到达的
    /// `ToolBatchSettled` 等）。
    pub finishing: bool,
    /// 已完成轮次累计用量（vocab 口径；失败轮用量由驱动器侧账本合并）。
    pub accrued_usage: Option<UsageInfo>,
    /// 最新一轮的实测占用（驱动器经 `handoff::occupancy` 注入；折叠判定的
    /// 分母权威。None = 尚无读数或窗口未声明）。
    pub context: Option<qaqh_types::ContextUsage>,
    /// 占用与折叠阈值快照（发送时刻的 spec 投影）。
    pub turn_config: TurnConfig,
}

/// 回合级配置快照：驱动器在发送/排水时刻从 `ProviderRequestSpec` 投影，
/// 占用收敛窗口通过 [`LoopState::observe_effective_window`] 逐轮回写。
#[derive(Debug, Clone, PartialEq)]
pub struct TurnConfig {
    /// 端点声明的上下文窗口（占用分母；0 = 未声明，不编百分比）。
    pub context_window: u32,
    /// 软阈值（`Config::auto_compact_threshold`，0 = 关闭折叠）。
    pub auto_compact_threshold: f64,
    /// turn 级重发预算。
    pub max_turn_retries: u32,
}

/// 排队/活跃回合的输入载荷：`ConversationSendMessage` 的纯数据投影，
/// 命令层映射（purpose/信封/子代理终态/附件）已在入队前完成。
#[derive(Debug, Clone)]
pub struct QueuedTurnInput {
    pub text: String,
    /// 命令层 message_id（`None` = 驱动器生成 `input_{ulid}`）。
    pub message_id: Option<String>,
    pub as_system: bool,
    pub purpose: InputPurpose,
    /// widget-directive §4：随输入到达的 modelContent 快照（已序列化值形态）。
    pub widget_context: Option<serde_json::Value>,
    /// 上传图（base64 原始字节投影;内容寻址外置在驱动器执行点落盘）。
    pub images: Vec<crate::session_input::InputImage>,
    /// 附件引用（命令层 `sha256:<64hex>` 透明串已映射为 `ContentRef::Blob`）。
    pub attachments: Vec<qaqh_core_vocab::ContentRef>,
    /// 跨代理信封（队列/触发语义由驱动器消费）。
    pub inter_agent: Option<InterAgentEnvelope>,
    /// 子代理终态通知（自动唤醒回合）。
    pub subagent_terminal: Option<SubagentTerminalView>,
    /// 发送时刻的回合配置快照。
    pub turn_config: TurnConfig,
}

/// 回合循环状态机状态（spec §1.1 逐字冻结字段面）。
#[derive(Debug, Clone, Default)]
pub struct LoopState {
    pub phase: LoopPhase,
    pub active_turn: Option<ActiveTurnState>,
    pub queued_inputs: VecDeque<QueuedTurnInput>,
    pub last_context: Option<UsageInfo>,
    pub handed_off_turn: Option<TurnId>,
    pub slimmed_turn: Option<TurnId>,
}

impl LoopState {
    /// 空闲态初始状态。
    pub fn new() -> Self {
        Self::default()
    }

    /// 会话是否已闭门（abandon / 交接封箱后拒绝新输入）。
    pub fn is_closed(&self) -> bool {
        matches!(self.phase, LoopPhase::Closed)
    }

    /// `truncate_turn` 后重置回合级历史标记：`handed_off`/`slimmed` 是
    /// 「每回合最多一次」的节流缓存，历史变短后必须作废；`last_context`
    /// 是上一次 provider 反馈的占用，宁可等下次反馈重算。
    pub fn reset_history_marks(&mut self) {
        self.handed_off_turn = None;
        self.slimmed_turn = None;
        self.last_context = None;
    }

    /// 交接封箱闭门（ADR-0016 切片 0）：封箱前入队的输入一律不再在死线上
    /// 开回合。与 abandon 不同——不取消在飞工作，回合照常完成。
    pub fn seal_closed(&mut self) {
        self.phase = LoopPhase::Closed;
        self.queued_inputs.clear();
    }

    /// abandon：闭门 + 清队 + 在飞回合标记取消（完成型输入落 `Cancelled`）。
    pub fn abandon(&mut self) {
        self.phase = LoopPhase::Closed;
        self.queued_inputs.clear();
        if let Some(active) = self.active_turn.as_mut() {
            active.cancel_requested = true;
        }
    }

    /// 驱动器在 `FinishTurn` 效果执行完毕后调用：清活动槽、回 Idle。
    pub fn clear_active(&mut self, turn_id: &TurnId) {
        if self
            .active_turn
            .as_ref()
            .is_some_and(|active| &active.turn_id == turn_id)
        {
            self.active_turn = None;
            if !self.is_closed() {
                self.phase = LoopPhase::Idle;
            }
        }
    }

    /// 开回合持久化失败（回合行从未建立）：仅撤销活动槽，无终态事实。
    pub fn abort_pending_start(&mut self) {
        self.active_turn = None;
        if !self.is_closed() {
            self.phase = LoopPhase::Idle;
        }
    }

    /// 驱动器逐轮回写占用收敛后的窗口分母（配置同步，不是状态转移）。
    pub fn observe_effective_window(&mut self, window: u32) {
        if let Some(active) = self.active_turn.as_mut() {
            active.turn_config.context_window = window;
        }
    }

    /// 驱动器逐轮占用观测（含失败轮的用量；vocab 用量的 `input_tokens` 即
    /// 输入总量口径，与 `handoff::total_input` 同值）。
    pub fn observe_occupancy(&mut self, context: Option<qaqh_types::ContextUsage>) {
        if let Some(active) = self.active_turn.as_mut() {
            active.context = context;
        }
    }

    /// 流式增量观测（进度回调线程直写，实时反映 Streaming 阶段）。
    pub fn observe_streaming(&mut self, round: u32, block_id: qaqh_core_vocab::BlockId) {
        if self.active_turn.is_some() && !self.is_closed() {
            self.phase = LoopPhase::Streaming { round, block_id };
        }
    }

    /// 交互升起（权限/ask）：活动回合进入 AwaitingInteraction。
    /// 无活动回合（如测试直调交互面）时保持现状。
    pub fn enter_awaiting_interaction(&mut self, interaction_id: InteractionId, call_id: ToolCallId) {
        if self.active_turn.is_some() && !self.is_closed() {
            self.phase = LoopPhase::AwaitingInteraction {
                interaction_id,
                call_id,
            };
        }
    }

    /// 交互收口：回到工具批次执行态。交互面直调（无回合）时保持现状。
    pub fn exit_awaiting_interaction(&mut self) {
        if self.active_turn.is_some() && !self.is_closed() {
            let round = self.active_turn.as_ref().map_or(0, |active| active.round);
            self.phase = LoopPhase::ExecutingToolBatch { round };
        }
    }

    /// 交接幂等标记（同回合第二次 handoff 只提示）。执行器在交接写入点调用。
    pub fn claim_handoff(&mut self, turn_id: &TurnId) -> bool {
        if self.handed_off_turn.as_ref() == Some(turn_id) {
            return false;
        }
        self.handed_off_turn = Some(turn_id.clone());
        true
    }

    /// 交接失败释放幂等标记（模型可重试交接）。
    pub fn release_handoff(&mut self, turn_id: &TurnId) {
        if self.handed_off_turn.as_ref() == Some(turn_id) {
            self.handed_off_turn = None;
        }
    }
}

impl ActiveTurnState {
    /// 由排队输入构造活跃回合（reducer 在 `SendInput` 空闲路径调用）。
    pub fn start(input: QueuedTurnInput, turn_id: TurnId, input_id: InputId) -> Self {
        let config = input.turn_config.clone();
        Self {
            turn_id,
            input_id,
            pending_input: input,
            round: 0,
            retry_budget: config.max_turn_retries,
            cancel_requested: false,
            folded_this_turn: false,
            finishing: false,
            accrued_usage: None,
            context: None,
            turn_config: config,
        }
    }
}
