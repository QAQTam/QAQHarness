//! 会话回合循环:owner 驱动的 输入 → provider → 流式增量 → 工具 → 终态。
//!
//! v4.10 P5-2:本文件只保留控制句柄与共享资源槽;全部运行职责落位如下——
//! - 决策:纯内存 Effect 状态机 [`crate::loop_sm`]（`step` 是唯一转移函数）;
//! - I/O:4 个窄 Trait [`crate::ports`]（ProviderPort / ToolExecutor /
//!   InteractionPort / SessionSink）,会话内实现都落在本类型上;
//! - 执行:薄异步驱动器 [`crate::loop_driver`]（效果 → port 调用 → 完成回灌）;
//! - 交互: [`crate::interaction_ctrl`]（权限/ask 槽位）;
//! - 工具派发: [`crate::tool_dispatch`] + [`crate::tool_batch`]（波次 + 短路）;
//! - 命令层映射与上下文组装: [`crate::session_input`]。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use qaqh_core_vocab::{ActivityState, ToolMode, TurnId};
use qaqh_ringing::ConversationSendMessage;
use qaqh_session::owner::SessionOwner;
use tokio::sync::mpsc;

use crate::loop_driver::{TurnRuntime, run_driver};
use crate::ports::DriverMsg;
use crate::loop_sm::{LoopEffect, LoopInput, LoopState, QueuedTurnInput, TurnConfig};
pub use crate::ports::PermissionAnswer;
use crate::ports::{AskReply, HooksCell};
use crate::ports::SessionSink as _;
use crate::provider_job::ProviderRequestSpec;
pub use crate::session_input::InterAgentDelivery;
use crate::session_input::{map_input_purpose, owner_input_block, queued_turn_input_from, unix_now_ms};
use crate::tool_job::WorkspaceToolPort;

pub use crate::ports::{LoopError, TurnTerminalNotice, TurnTerminalPort, WorkspaceResolver};
pub(crate) use crate::ports::{read_clone, spawn_task};

/// turn 级重发预算:同一 turn 内因瞬态 provider 失败(见
/// [`crate::provider_job::retryable_failure`])原样重发的额外尝试次数。
pub(crate) const MAX_TURN_RETRIES: u32 = 1;



/// 回合循环:一个会话一个实例;回合互斥、输入排队、交互登记都在这里。
pub struct SessionLoop {
    pub(crate) session_id: String,
    pub(crate) owner: Arc<SessionOwner>,
    pub(crate) port: Arc<WorkspaceToolPort>,
    pub(crate) lifecycle: qaqh_session::owner::ToolLifecycle,
    spec: RwLock<ProviderRequestSpec>,
    cwd: RwLock<PathBuf>,
    /// 纯内存状态机(唯一决策面;所有转移经 `loop_sm::step`)。
    pub(crate) sm: Mutex<LoopState>,
    /// 活跃回合的驱动器资源(取消 watch / 消息流 / 重发素材)。
    pub(crate) runtime: Mutex<Option<TurnRuntime>>,
    /// 驱动器消息通道(控制面预扣效果 + 异步完成回灌)。
    pub(crate) effects_tx: mpsc::UnboundedSender<DriverMsg>,
    /// 驱动任务句柄(shutdown 等待退出)。
    pub(crate) driver: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 最近一次 provider 轮的实测占用(页脚/折叠口径,跨回合生效;
    /// truncate 后清零——与 v4.9 last_context 同生命周期)。
    pub(crate) last_occupancy: Mutex<Option<qaqh_types::ContextUsage>>,
    /// 最近一次回合活动的毫秒时钟(idle 卸载的判据)。
    last_activity_ms: AtomicU64,
    /// 回合收口→排水衔接窗口:清掉 active_turn 到 ScheduleNextQueuedTurn/drain_next
    /// 消费队首之前保持为 true,消除跨回合空窗假醒,同时不把空闲 QueueOnly 误判在飞。
    pub(crate) draining: AtomicBool,
    /// D1-1 §2:事件驱动活动快照出口(RootHandle cells 单权威写入端,装配期
    /// 注入一次)。None = 独立测试装配,保持 owner 泵广播的现语义。
    pub(crate) activity_out: RwLock<Option<Arc<crate::session_sink::ActivityEmit>>>,
    /// ADR-0014:终态通知端口(registry 注入;未注入 = 不回传)。
    terminal_port: RwLock<Option<TurnTerminalPort>>,
    /// ADR-0038:生命周期 hooks(None = 无 hook 声明,零开销直通)。
    pub(crate) hooks: Arc<HooksCell>,
    /// ADR-0041:回合边界 workspace 重解析钩子(装配期注入)。
    workspace_resolver: RwLock<Option<WorkspaceResolver>>,
    // ── 交互槽位(interaction_ctrl 持有语义) ──
    pub(crate) permissions: Mutex<HashMap<String, tokio::sync::oneshot::Sender<PermissionAnswer>>>,
    pub(crate) asks: Mutex<HashMap<String, tokio::sync::oneshot::Sender<AskReply>>>,
    /// 本回合升起、未决的交互 id(中断时统一取消)。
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
        // 驱动任务:弱引用挂接,SessionLoop 析构后自然退出。
        let weak = Arc::downgrade(&loop_);
        let driver = spawn_task(async move {
            run_driver(weak, effects_rx).await;
        });
        *loop_.driver.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(driver);
        loop_
    }

    /// ADR-0038:注入会话 hooks(装配期调用)。SessionStart 观察事件在此触发。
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

    /// 当前工作目录(hook 信封 cwd / trust 判据)。
    pub(crate) fn current_cwd(&self) -> PathBuf {
        read_clone(&self.cwd)
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// ADR-0014:注入终态通知端口(registry 装配时调用)。
    pub fn set_terminal_port(&self, port: TurnTerminalPort) {
        *self
            .terminal_port
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(port);
    }

    /// D1-1 §2:注入活动快照出口(装配期单次;每次发射短读锁纯内存转发,
    /// 零 IO、零 Actor 往返)。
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

    /// ADR-0041:装配期注入 workspace 重解析钩子(registry 侧捕获 owners)。
    pub fn set_workspace_resolver(&self, resolver: WorkspaceResolver) {
        *self
            .workspace_resolver
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(resolver);
    }

    /// 当前会话实时工具目录(模型能力由调用方解析后传入)。
    pub fn tool_catalog(
        &self,
        mode: ToolMode,
        capabilities: &qaqh_types::ModelCapabilities,
    ) -> qaqh_core_vocab::ToolCatalog {
        self.port.tool_catalog(mode, capabilities)
    }

    /// 本回合生效的工作区根:注册表绑定落 worktree 时热切换端口快照与环境块
    /// cwd(ADR-0041 决策 3/4 的派生式同步)。
    ///
    /// 只在回合边界调用(工具调用互斥,无并发回合),切换经
    /// [`WorkspaceToolPort::swap_workspace_root`] 连沙箱 spec 一起重派生;
    /// 解析为 `None` / 与当前相同 / 未注入钩子时保持现状,绝不静默沿用失效
    /// 路径——失效回退的响亮 warn 在 `ensure_session_workspace` 里。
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

    /// 当前活动回合(无则 None)。
    pub fn active_turn(&self) -> Option<String> {
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active_turn
            .as_ref()
            .map(|active| active.turn_id.as_str().to_string())
    }

    /// 循环侧活动状态(契约三态):活动回合 = Running,空闲 = Idle。
    /// 等待用户由 [`Self::waiting_user`] 单独表达。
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

    /// 回合内挂起交互(权限/ask 应答槽非空)。
    pub fn waiting_user(&self) -> bool {
        !self.permissions.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_empty()
            || !self.asks.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_empty()
    }

    /// 当前是否有回合在飞(含驱动器收口→排水衔接窗口;空闲态显式 QueueOnly
    /// 只入队不触发回合,不计入在飞)。
    pub fn turn_inflight(&self) -> bool {
        self.active_turn().is_some() || self.draining.load(Ordering::Acquire)
    }

    /// 距最近一次回合活动(开回合/收尾)的秒数,idle 卸载判据。
    pub fn idle_secs(&self) -> u64 {
        let last = self.last_activity_ms.load(Ordering::Acquire) as i64;
        let delta = unix_now_ms() - last;
        u64::try_from(delta).unwrap_or(0) / 1000
    }

    /// 待处理输入数:排队输入 + 活动回合未合并的 steer。
    /// wait_agent 的输入到达检测只看这个,不依赖任何持久化游标。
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

    /// 关停(abandon 语义):取消活动回合、丢弃排队输入、释放交互应答槽。
    /// 不等待回合任务退出——owner 泵线程持有全部落库职责,任务收尾与
    /// 实例生命周期解耦;回合任务感知取消后自行把挂起交互按 Cancelled 结算。
    pub fn abandon(&self) {
        let effects = {
            let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            self.draining.store(false, Ordering::Release);
            loop_sm_step(&mut sm, LoopInput::Abandon)
        };
        // 同步可执行面:取消信号 + 交互槽清空(与 v4.9 abandon 同序)。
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

    /// 输入入口:空闲开回合;活动中 Transcript 立即落块,Steer/Interject
    /// 合并进下一轮,其余入队(下一回合)。
    pub fn send_input(self: &Arc<Self>, input: ConversationSendMessage) -> Result<(), LoopError> {
        let purpose = map_input_purpose(&input.input_purpose);
        let merges_into_round =
            matches!(purpose, qaqh_ringing_v3::InputPurpose::Steer | qaqh_ringing_v3::InputPurpose::Interject);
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
                // Steer/Interject 立即落块(durable Transcript),文本与 widget
                // 快照并入下一轮请求(§4:两者都是落库的 durable 事实)。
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
        // 空闲开回合:同步步进状态机(PersistStartTurn 交给驱动器执行),
        // 取消 watch 与运行态槽先建——cancel_turn 在驱动器开工前必须可信号。
        let effects = loop_sm_step(&mut sm, LoopInput::SendInput(queued));
        drop(sm);
        // 空闲态 QueueOnly 只入队不开回合:不分配悬空 TurnRuntime,也不刷新活动时钟。
        if effects.is_empty() {
            return Ok(());
        }
        let trigger = if input.subagent_terminal.is_none() {
            crate::session_input::local_envelope_from(&input)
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

    /// 取消活动回合(给出的 turn_id 不匹配时忽略,返回是否生效)。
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
            loop_sm_step(&mut sm, LoopInput::CancelTurn { turn_id: input_turn_id })
        };
        // 取消信号必须同步到达(在飞 provider/工具/交互靠 watch 收口)。
        if let Some(runtime) = self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_ref() {
            let _ = runtime.cancel.send(true);
        }
        // EmitTurnPhase 是同步可执行效果( owner 泵排队写),就地执行以保持
        // 事件序(Cancelling 先于排水期结算);EmitActivity 同律——Cancelling
        // 必须即时进 cells 快照,不得排在驱动器完成的 Idle 之后;其余效果交驱动器。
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

    /// 撤回:`turn_id` **含自身**及其后的历史硬截断,由 owner 泵落库并发布
    /// `TimelineTruncated`。在飞回合的冲突判据在写点(owner 泵)裁决,这里不重复
    /// 设一道锁——两处判据迟早会漂移。
    ///
    /// 截断成功后把回合级内存标记一并作废:`handed_off`/`slimmed` 只是
    /// 「每回合最多一次」的节流缓存,留着会指向一条已不存在的回合;`last_context`
    /// 是上一次 provider 反馈的占用,历史变短后它高估上下文,宁可等下次反馈重算,
    /// 也不拿旧值去算 handoff 压力。
    pub fn truncate_turn(&self, turn_id: &str) -> Result<(), LoopError> {
        // `truncate_from_turn` 改 async(P1-2/L-03)。调用链
        // `command.rs(Route::Engine) → send_ringing_command → 目标树 RootActor
        // （SendRinging 消息,树内串行）→ 本函数` 整段在阻塞池
        // 上且跨不过 await,故走项目唯一的同步→异步桥;在 worker 上误用会当场
        // panic,不会像旧实现那样静默把 worker 钉在 `rx.recv()` + fsync 上。
        qaqh_workspace::async_rt::block_on_host(self.owner.truncate_from_turn(turn_id))?;
        self.sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .reset_history_marks();
        // 历史变短后旧占用高估上下文,宁可等下次反馈重算。
        *self
            .last_occupancy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        Ok(())
    }

    /// 工具权限应答(call_id 不匹配 = 忽略)。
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

    /// ask 交互应答(interaction_id 不匹配 = 忽略)。
    pub fn respond_interaction(
        &self,
        interaction_id: &str,
        answers: Vec<(String, String)>,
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

    /// 本会话是否已完成首回合工具面冻结(`qaqh-runtime` 控制面写入闸)。
    pub fn is_tool_surface_frozen(&self) -> bool {
        self.port.is_surface_frozen()
    }

    /// 配置重载后同步 provider、工具目录与执行策略(下一轮生效)。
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
        // 重载后的清单来自 allowlist 过滤,必须把控制面工具补回去。
        crate::handoff::ensure_declared(&mut spec.tools);
        // `session_title` 只对根会话、且无标题或 auto 标题时在场(任务需求变化
        // 时可修订;客户端起过名的会话永不声明)。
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

    /// 关停:取消活动回合并等待驱动任务退出。
    pub async fn shutdown(self: Arc<Self>) {
        // ADR-0038:SessionEnd 观察(先于槽位拆除,hook 能看到完整会话态)。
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
        let driver = self
            .driver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(driver) = driver {
            let _ = driver.await;
        }
    }

    /// 从 SQLite blocks/turns 组装 provider 消息流(测试/诊断面;驱动器在
    /// 开回合执行点经 SessionSink::snapshot + session_input::assemble_messages
    /// 走同一投影)。
    #[cfg(test)]
    pub(crate) async fn assemble_context(&self) -> Result<Vec<qaqh_types::Message>, LoopError> {
        let snapshot = self.owner.snapshot().await?;
        Ok(crate::session_input::assemble_messages(&self.session_id, &snapshot))
    }

    /// 发送时刻的回合配置快照(spec 投影,状态机折叠判定的测量输入)。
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

    /// 最近一次 provider 反馈的实测占用(footer/交接台账口径)。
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

    /// 排队输入弹出口(驱动器排水执行面)。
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

    /// 状态机步进单点(驱动器与控制面共用;锁外执行效果)。
    pub(crate) fn step_sm(&self, input: LoopInput) -> Vec<LoopEffect> {
        let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        loop_sm_step(&mut sm, input)
    }
}

/// 状态机步进的自由函数形态(避免与 [`SessionLoop::step_sm`] 的锁序纠缠)。
pub(crate) fn loop_sm_step(state: &mut LoopState, input: LoopInput) -> Vec<LoopEffect> {
    crate::loop_sm::step(state, input)
}

