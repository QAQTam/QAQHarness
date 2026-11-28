//! 回合循环的 4 个窄 Trait 与其载荷类型（spec §1.2）。
//!
//! 驱动器（`loop_driver.rs`）只通过这四个接缝触碰外部世界：
//!
//! - [`ProviderPort`]：对接 qaqh-gate SSE/Responses 流与取消；
//! - [`ToolExecutor`]：承载 `WorkspaceToolPort` 与 `tool_batch` 波次调度；
//! - [`InteractionPort`]：权限/Ask 登记与回答等待（不漏挂起交互）；
//! - [`SessionSink`]：对接 SessionOwner（P5-1 已直接产出 v3::SessionEvent）。
//!
//! 四个 Trait 的会话内实现都落在 `SessionLoop` 上（单一装配点），驱动器以
//! `dyn` 视图消费，保证解耦边界真实存在。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use qaqh_core_vocab::{InputId, InteractionId, TurnId};
use qaqh_ringing_v3::BlockView;
use qaqh_session::db::DbError;
use qaqh_types::Message;
use tokio::sync::watch;

use crate::loop_sm::{DeclaredToolUse, LoopInput, SettledToolOutcome};
use crate::progress::AttemptBlocks;
use crate::provider_job::ProviderOutcome;
use crate::session_persist::InterruptReason;

/// 手工装箱的异步返回（与 tool-core v2 的 `BoxToolFuture` 同风格，保持
/// dyn 兼容且不引入 async_trait 依赖）。
pub type BoxFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// 一次 provider 请求的完整载荷（请求体由驱动器在执行点组装）。
pub struct ProviderRequest {
    pub turn_id: TurnId,
    pub round: u32,
    pub messages: Vec<Message>,
    /// 文本续写（A 路）的 prefill 前缀：只进本次请求的瞬态尾，永不入库。
    pub text_seed: Option<String>,
    /// 回合取消信号。
    pub cancel: watch::Receiver<bool>,
    /// 流式展示通道（owner 直通，不落库）。
    pub progress: Option<crate::progress::ProgressStream>,
}

/// 会话级 hooks 共享槽（装配期注入，端口在调用时刻读取）。
#[derive(Default)]
pub struct HooksCell(std::sync::RwLock<Option<std::sync::Arc<crate::session_hooks::SessionHooks>>>);

impl HooksCell {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, hooks: std::sync::Arc<crate::session_hooks::SessionHooks>) {
        *self.0.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(hooks);
    }

    pub fn get(&self) -> Option<std::sync::Arc<crate::session_hooks::SessionHooks>> {
        self.0.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }
}

/// PreToolUse 门在批次入口的裁决集（call_id 维度；改写后的入参由驱动器在
/// 声明与批次入口一次性应用，不再进入本结构）。
#[derive(Default)]
pub struct HookDirectives {
    /// deny → 调用按失败结算。
    pub denials: HashMap<String, String>,
    /// ask 理由 → 策略放行也强制权限交互。
    pub asks: HashMap<String, String>,
    /// hook 信封 cwd。
    pub cwd: String,
}

/// 一个工具批次的执行载荷。
pub struct ToolBatch {
    pub turn_id: TurnId,
    pub round: u32,
    pub uses: Vec<DeclaredToolUse>,
    pub cancel: watch::Receiver<bool>,
    pub hook: HookDirectives,
}

/// 批次执行结果：模型回传投影 + 交接事实 + 持久化失败（Fail-Closed 上抛）。
pub struct ToolBatchOutcome {
    pub results: Vec<SettledToolOutcome>,
    pub handed_off: bool,
    /// 回传模型的 tool 消息序列（保持声明顺序）。
    pub model_messages: Vec<Message>,
    /// tool_result 块落库失败(码,文案)——驱动器 Fail-Closed 收口。
    pub persist_failure: Option<(String, String)>,
}

/// 权限/Ask 交互的应答。
#[derive(Debug, Clone, Copy)]
pub struct PermissionAnswer {
    pub approved: bool,
    pub trust_folder: bool,
    pub scope: qaqh_core_vocab::PermissionGrantScope,
}

/// ask 交互的应答载荷。
pub enum AskReply {
    Answers(Vec<(String, String)>),
    Dismissed,
}

/// 对接 qaqh-gate SSE/Responses 流与取消。
pub trait ProviderPort: Send + Sync {
    /// 执行一轮 provider 请求（含流式进度直通与取消观测）。
    fn run_round(&self, request: ProviderRequest) -> BoxFuture<'_, ProviderOutcome>;
}

/// 承载 WorkspaceToolPort + tool_batch 波次调度。
pub trait ToolExecutor: Send + Sync {
    /// 执行一轮助手消息声明的全部工具调用；`persist_failure` 非空时驱动器
    /// Fail-Closed 收口回合。波次并发经借用 future 的 join 调度（同任务内
    /// 真并发轮询，语义与 v4.9 JoinSet 一致且免 'static 约束）。
    fn execute_batch(&self, batch: ToolBatch) -> BoxFuture<'_, ToolBatchOutcome>;
}

/// 权限/Ask 登记与回答 await（不漏挂起交互）。
pub trait InteractionPort: Send + Sync {
    /// 权限交互：登记 oneshot、升起交互、等待应答。`Ok(None)` = 回合取消。
    fn request_permission(
        &self,
        turn: &TurnId,
        call_id: &str,
        details: &qaqh_ringing_v3::PermissionRequestView,
        cancel: &watch::Receiver<bool>,
    ) -> BoxFuture<'_, Result<Option<(InteractionId, PermissionAnswer)>, DbError>>;

    /// ask 交互：问题即请求，答案即工具结果。
    fn run_ask(
        &self,
        turn: &TurnId,
        call_id: &str,
        input: &serde_json::Value,
        cancel: &watch::Receiver<bool>,
    ) -> BoxFuture<'_, Result<(bool, String), DbError>>;

    /// 回合取消/中断时批量取消挂起交互。
    fn resolve_pending_interactions(
        &self,
        turn: &TurnId,
    ) -> BoxFuture<'_, Result<(), DbError>>;
}

/// 对接 SessionOwner 的落库与广播面（P5-1 已直接产出 v3::SessionEvent）。
pub trait SessionSink: Send + Sync {
    /// 开回合：turn 行 + `TurnStarted`/`ActivityChanged` 广播。
    fn start_turn(&self, turn_id: &TurnId, input_id: &InputId) -> BoxFuture<'_, Result<(), DbError>>;
    /// 落一个 durable 时间线块（输入/工具结果/助手 seal 共用）。
    fn append_block(&self, block: BlockView) -> BoxFuture<'_, Result<(), DbError>>;
    /// steer 等无序块的排队写口（owner 泵回填 ord，同步面）。
    fn queue_block(&self, block: BlockView) -> Result<(), DbError>;
    /// 会话快照（上下文组装与 file_ledger 的唯一读源）。
    fn snapshot(&self) -> BoxFuture<'_, Result<qaqh_ringing_v3::SessionSnapshot, DbError>>;
    /// 终态 seal：推理块 + 答案块（复用流式展示的块身份）。
    fn seal_response(
        &self,
        turn: &TurnId,
        blocks: &AttemptBlocks,
        outcome: &ProviderOutcome,
    ) -> BoxFuture<'_, Result<(), DbError>>;
    /// 中断路径 seal：只保留已流出文本，无用量。
    fn seal_partial(
        &self,
        turn: &TurnId,
        blocks: &AttemptBlocks,
        outcome: &ProviderOutcome,
    ) -> BoxFuture<'_, Result<(), DbError>>;
    /// 声明工具调用并落 ToolCall 时间线块。
    fn declare_tool_calls(
        &self,
        turn: &TurnId,
        uses: &[DeclaredToolUse],
    ) -> BoxFuture<'_, Result<(), DbError>>;
    /// B 路重发注入：截断前缀 seal + 失败 tool_result 块落库后才并进 messages。
    fn inject_failed_tool_results<'a>(
        &'a self,
        turn: &'a TurnId,
        outcome: &'a ProviderOutcome,
        blocks: &'a AttemptBlocks,
        messages: &'a mut Vec<Message>,
    ) -> BoxFuture<'a, Result<(), DbError>>;
    /// 回合终态：按 terminal 选持久化路径 + Stop 观察 + 终态端口单点通知。
    fn finish_turn(
        &self,
        turn_id: &TurnId,
        terminal: qaqh_core_vocab::TurnTerminal,
        usage: Option<qaqh_core_vocab::UsageInfo>,
    ) -> BoxFuture<'_, ()>;
    /// 中断收口（append 输入块失败等 Crash 路径）。
    fn interrupt_turn(&self, turn: &TurnId, reason: InterruptReason) -> BoxFuture<'_, ()>;
    /// UserPromptSubmit 门拒绝（prompt 不入库、不建回合）。
    fn prompt_blocked(&self, reason: &str);
    /// 回合非终态 phase 迁移（Cancelling 等）。
    fn turn_phase(&self, turn_id: &TurnId, phase: qaqh_core_vocab::TurnPhase);
    /// provider 重发公告（display-only，owner 单点换算 ms）。
    fn retry_notice(&self, attempt: u32, max_attempts: u32, delay_secs: u64, error: &str);
    /// 活动状态观测。owner 在开/收回合自带 `ActivityChanged` 广播，本口为
    /// P5-3/P5-4 的会话外活动投影预留（当前 no-op）。
    fn emit_activity(&self, state: qaqh_core_vocab::ActivityState, turn_id: Option<&TurnId>);
}

/// 驱动器消息：同步控制面预扣的效果 / 异步完成回灌 / hook 门控输入。
pub(crate) enum DriverMsg {
    /// 控制面已步进状态机，效果待执行。
    Effects(Vec<crate::loop_sm::LoopEffect>),
    /// 异步完成回灌（provider/批次/交互）。
    Input(Box<LoopInput>),
    /// 关停驱动任务（abandon 语义已由 Effects 侧完成）。
    Shutdown,
}

// ── 回合循环公共类型(session_loop 门面路径经 re-export 保持兼容) ───────────

/// ADR-0041:会话 workspace 的回合边界重解析钩子(registry 装配期注入,
/// 闭包捕获 owners,单一路径 = `ensure_session_workspace`)。
pub type WorkspaceResolver = std::sync::Arc<dyn Fn(&str) -> Option<std::path::PathBuf> + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum LoopError {
    #[error("session loop is closed")]
    Closed,
    #[error(transparent)]
    Db(#[from] qaqh_session::db::DbError),
}

/// ADR-0014:回合终态通知。loop 只报告终态,路由(血缘判定/向父回传)
/// 由 registry 决定——loop 不知道也不该知道 lineage。
pub struct TurnTerminalNotice {
    pub session_id: String,
    pub turn_id: String,
    pub terminal: qaqh_core_vocab::TurnTerminal,
    pub error: Option<String>,
    /// 触发本回合的 inter-agent 信封(None = 用户/系统输入)。
    pub trigger: Option<crate::session_input::InterAgentEnvelope>,
}

/// 终态通知端口:装配后由 registry 注入(`set_terminal_port`)。
pub type TurnTerminalPort = Arc<dyn Fn(TurnTerminalNotice) + Send + Sync>;

/// 回合任务统一 spawn 口:daemon 在 tokio 上下文里直接 spawn;CLI/测试等
/// 同步调用方回落进程级共享运行时(L-33 收敛:宿主 ambient 句柄单源)。
pub(crate) fn spawn_task<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    qaqh_workspace::async_rt::runtime_handle().spawn(future)
}

pub(crate) fn read_clone<T: Clone>(lock: &RwLock<T>) -> T {
    lock.read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}
