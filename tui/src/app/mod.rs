//! App 状态机：输入路由、wire 事件消费、命令发送、覆盖层。
//!
//! 事件驱动（无轮询泵）：所有后端状态变化经 runtime 消息到达后立即生效，
//! UI 在同一帧内重绘。

/// 账号面（ChatGPT 套餐 / DeepSeek 账号）的纯状态与判定逻辑。
pub mod account;
mod account_ops;
mod action_ops;
pub(crate) mod anim;
mod api;
/// 用系统浏览器打开授权页（只放行 http(s)）。
pub mod browser;
mod composer_ops;
mod conn;
pub(crate) mod conversation_transcript;
mod dispatch;
pub(crate) mod exec_panel;
pub(crate) mod export;
mod interaction;
pub(crate) mod keymap;
mod overlay;
mod overlay_keys;
mod overlay_ops;
pub(crate) mod pager;
mod paste_guard;
/// 终端二维码（半块渲染）：`/remote` 页给手机扫码用。
pub mod qr;
/// `/remote` 页状态：远端直连目标与设备配对（见模块头的三条边界）。
pub mod remote;
pub(crate) mod remote_ops;
pub mod render_line;
pub mod session;
mod session_events;
mod session_ops;
pub mod settings;
mod settings_ops;
pub mod sidebar_ops;
pub mod slash;
pub mod subagent;
pub mod team;
pub mod timeline_model;
mod transcript_ops;
pub(crate) mod transcript_view;
/// RingingV3 权威载荷的测试构造器（快照/事件/工具视图）。
#[cfg(test)]
pub(crate) mod v3_fixtures;

pub use api::ApiCtx;
pub use conn::{ConnPhase, StartupIntent, StreamIssues, reconcile_conn};
pub use overlay::{
    AttachSubmit, ConfirmAction, Overlay, Toast, WorkspacePick, WorkspacePickAction,
    prune_session_id_bound_overlays,
};
pub(crate) use overlay::{ManagerRow, WorkspacePickTarget};

use self::keymap::{GlobalKey, ModalRoute};
use self::paste_guard::PasteGuard;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyEvent, MouseEvent};

use crate::app::slash::SlashCmd;
use crate::protocol::{
    ActivityState, BlockKind, CommandInteractionResolution, CommandRequest, CommandResponse,
    ConfigDto, ConfigRequest, ConfigResponse, ContentHash, ContentRef, ControlRequest,
    ControlResponse, ImageRefView, InputId, InteractionId, InteractionKind, InteractionView,
    PairingRequest, PairingResponse, SessionEvent, SessionEventFrame, SessionId, SessionRequest,
    SessionResponse, SessionSnapshot, SessionSummary, TeamOverview, TodoListSnapshot,
    TranscriptPage, TurnTerminal, WorkspaceEntry, WorkspaceId, WorkspaceRequest, WorkspaceResponse,
};
use crate::runtime::{ConnEvent, Runtime, RuntimeMsg, StreamKey};
use session::{
    AskPanel, AskQuestion, Composer, PermissionPanel, SessionState, StreamPhase,
    sync_streaming_from_timeline,
};
use team::TeamState;

// 单会话内存回合**不设硬上限**。
//
// 历史上这里有个 `TURNS_CAP = 400` 的计数切片。删除它的理由：
//
// 1. **已有内存节省机制，但不是活跃会话字节数的硬上限**：
//    - 后端：seal 后 offload 壳化（正文截 512、`tool.output`/`diff` 清空、
//      全文落 `ringing-offload` sidecar）。实测 daemon 快照 5e34cca4：
//      102 回合 / 71 已 offload，每回合 140KB → 10KB（14×）。
//    - 前端：最近 4 会话渲染缓存 LRU；块行 Arc 共享、只复制可见窗口。
//      当前仍缓存已加载块的渲染结果，不是“只保视口附近段”的完全虚拟化。
// 2. **计数切片会丢数据且违反「丢弃必须可见」**：整回合消失，比后端 offload
//    的「保留 512 字符预览 + 全文可回取」差。
// 3. **它是性能悬崖**：`cap_turns` 每回合从头部丢 1 个，配合旧的
//    `turn_idx` 编号会让每个回合的缓存键都失效（实测丢 1 个 → 19/19 全量重渲）。
//    现已改用稳定编号 `turn_number()` 消解；`cap_turns` 函数保留作兜底能力。

/// app 后台任务回传的结果。
// 大变体承载完整协议响应；Box 化属性能优化，推迟到独立任务（不影响正确性）。
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum ActionResult {
    Bootstrap {
        session_id: String,
        result: Result<Box<SessionSnapshot>, String>,
    },
    /// 向上翻页（`SessionRequest::TranscriptPage`）的结果。
    Page {
        session_id: String,
        result: Result<Box<TranscriptPage>, String>,
    },
    /// 新建会话（`SessionResponse::Created` 携带权威摘要）。
    SessionCreated(Result<SessionSummary, String>),
    /// 工作区注册表快照（`WorkspaceRequest::List`）。
    Workspaces {
        result: Result<Vec<WorkspaceEntry>, String>,
    },
    /// 工作区命令（create/move/detach/set）的ack：Ok = 刷新注册表与会话列表。
    WorkspaceAck {
        label: &'static str,
        result: Result<(), String>,
    },
    /// 大内容按哈希取回（工具输出/附件预览）。
    Content {
        session_id: String,
        content_id: String,
        result: Result<String, String>,
    },
    /// 会话/命令域的一次性受理回执（调用方已把具体应答折成 `Result<(), _>`）。
    ///
    /// 只保留「成功/失败 + 标签」：V3 的受理语义是 `CommandResponse`（`Accepted`
    /// 表示已入队，真正开始由 `TurnStarted` 宣告），没有 V2 那套 receipt 轮询，
    /// 所以除新建会话外都不需要回执载荷。
    Ack {
        session_id: Option<String>,
        label: &'static str,
        result: Result<(), String>,
    },
    SessionList(Result<Vec<SessionSummary>, String>),
    /// `provider.list` 的 typed 结果（model_selection 的目录来源）。
    ProviderCatalog(Result<session::ProviderCatalog, String>),
    ConfigLoaded(Result<ConfigDto, String>),
    ConfigWrite {
        label: &'static str,
        /// 写后权威配置读模型（`PatchFull` 直返 `FullDocument` 解析结果；目录写口为 `None`，配置未变）。
        result: Result<Option<ConfigDto>, String>,
    },
    Uploaded {
        session_id: String,
        path: String,
        result: Result<ContentHash, String>,
    },
    /// `/remote`：一次性配对邀请（邀请码 + 到期时刻）。
    PairInvite(Result<session::PairInvite, String>),
    /// `/remote`：设备列表结果（内容不含 token 材料，可直接上屏）。
    Devices(Result<Vec<crate::protocol::DeviceView>, String>),
    /// `/remote`：吊销结果。`device_id` 随结果回传，用来精确清掉两步确认的置位——
    /// 失败时不能把用户的「再按一次确认」状态一起吞掉。
    DeviceRevoked {
        device_id: String,
        result: Result<(), String>,
    },
    /// `/remote`：换连接目标的重连结果（`Ok` 带目标描述，页面直接显示连上了哪)。
    RemoteReconnect {
        result: Result<String, String>,
    },
    Todos {
        session_id: String,
        result: Result<TodoListSnapshot, String>,
    },
    Team {
        session_id: String,
        result: Result<Box<TeamOverview>, String>,
    },
    /// 账号面（`siwc.*` / `dsaccount.*`）的一次服务调用结果。
    ///
    /// 载荷保持 `Value`：typed DTO 在 `account_ops` 里落地（解析失败必须可见，
    /// 而不是在这一层悄悄换成默认值）。
    Account(account_ops::AccountResult),
}

/// Toast 级别（纯展示层概念；v3 事件不再携带级别字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    Warn,
    Error,
}

// 小变体（Key/Mouse/Tick）与大负载变体混排；Box 化推迟到独立性能任务。
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum AppMsg {
    Runtime(RuntimeMsg),
    Action(ActionResult),
    Key(KeyEvent),
    Mouse(MouseEvent),
    Paste(String),
    Resize,
    Tick,
    /// 终端窗口失去焦点：指针的 hover/pressed/capture 必须全部作废。
    ///
    /// 由终端输入层在收到 `Event::FocusLost` 时合成（spec §3.3 / P0-C-2）。
    FocusLost,
    /// 原生目录选择器关闭（`C` 注册工作区）：None = 用户取消。
    ///
    /// 选择器在独立线程上跑 Win32 IFileDialog（rfd + spawn_blocking），
    /// 结果经本帧回主循环——渲染线程绝不等待对话框。
    FolderPicked(Option<String>),
}

// ───────────────────────── ask 交互：结构化题目 ─────────────────────────
//
// RingingV3 把 Ask 题目做成 `InteractionView.questions: Vec<AskQuestionView>`
// 随交互帧直供（`ADR-0042`「开箱即渲染」）：本仓不再解析 ASK v1 散文，也没有
// 「正文畸形」这条失败路径。唯一需要兜底的是**零题目**——空面板会吞掉全部按键
// （见 `interaction::ask_key`），此时给一道自由文本题，让用户至少能交回文字。
fn ask_panel_from_view(interaction: &InteractionView) -> (session::AskMode, Vec<AskQuestion>) {
    let questions: Vec<AskQuestion> = interaction
        .questions
        .iter()
        .map(|question| AskQuestion {
            id: question.id.clone(),
            question: question.prompt.clone(),
            options: question.options.clone(),
            allow_custom: question.allow_free_text,
            multiple: question.multiple,
        })
        .collect();
    if questions.is_empty() {
        return (
            session::AskMode::Single,
            vec![AskQuestion {
                id: "q1".to_string(),
                question: if interaction.body.is_empty() {
                    interaction.title.clone()
                } else {
                    interaction.body.clone()
                },
                options: interaction.options.clone(),
                allow_custom: true,
                multiple: false,
            }],
        );
    }
    let mode = if questions.len() > 1 {
        session::AskMode::Batch
    } else {
        session::AskMode::Single
    };
    (mode, questions)
}

use self::settings::{FieldKind, SettingsState};

/// 弹窗里一个**可点目标**。
///
/// 这是"语义目标"，不是坐标：坐标由渲染层按同一套布局算（见
/// `ui::v2::modal::hit_test`），命中后回填到这里，绘制时按它上色。
/// 刻意不含任何 ratatui 类型，保持 app 层不依赖渲染细节。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalHit {
    /// ask 的第 `question` 题的第 `option` 个选项。
    AskOption {
        question: usize,
        option: usize,
    },
    /// ask 的「自定义输入」项。
    AskCustom {
        question: usize,
    },
    /// 批准（仅本次）。
    PermissionApprove,
    /// 批准（本会话内同类请求放行）。
    PermissionApproveSession,
    /// 批准（持久放行，落配置）。
    PermissionApprovePersistent,
    PermissionDeny,
    PermissionTrust,
}

/// Workspace 里一个可点目标。
///
/// 与 [`ModalHit`] 一样只保存语义索引，不保存终端坐标；实际坐标由
/// `ui::v2::workspace` 的共享几何函数在绘制与命中测试时各算一次，但两边
/// 使用同一份布局/窗口算法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceHit {
    SessionRow(usize),
    /// 管理台的分组头行（`SessionRow` 的下标空间与它共享）。点击无动作，
    /// 仅提供 hover 高亮——动作在键盘（分组头上 n = 在该工作区新建）。
    GroupRow(usize),
    HistoryTurn(usize),
    TodoTask(usize),
    SubagentRow(usize),
    SettingsRow(usize),
    Account(account::AccountAction),
    Back,
}

pub struct App {
    pub quit: bool,
    pub runtime: Arc<Runtime>,
    pub msg_tx: tokio::sync::mpsc::UnboundedSender<AppMsg>,

    pub tabs: Vec<String>,
    pub sessions: HashMap<String, SessionState>,
    /// root session_id → Team projection（roster / inbox）。
    pub teams: HashMap<String, TeamState>,
    /// Child id → live status observed before the owning Team snapshot arrived.
    ///
    /// Team deltas are ephemeral; a child can become `running` while the root
    /// snapshot is still in flight. Keep the hint until the Team projection can
    /// supply the agent identity.
    pending_team_status: BTreeMap<String, crate::protocol::TeamAgentStatus>,
    pub active: usize,

    pub overlays: Vec<Overlay>,
    pub conn_phase: ConnPhase,
    pub epoch: String,
    /// 最近一次发送的原草稿（session_id, text）：发送被拒（如 turn_busy）时
    /// 回填 composer，避免用户整段重打。发送被接受或回填后清空。
    pub last_rejected_send: Option<(String, String)>,
    pub conn_error: Option<String>,
    /// 处于告警状态的流账本（相位与 `conn_error` 由它推导，见 [`reconcile_conn`]）。
    pub stream_issues: StreamIssues,

    /// 鼠标当前悬停的弹窗目标（`?1003h` 移动上报；只对弹窗有意义）。
    pub modal_hover: Option<ModalHit>,
    /// 鼠标**按下且未松开**的目标。松开时若仍命中同一目标才提交——
    /// 这是按钮的基本语义（按下后拖出去 = 取消）。
    pub modal_pressed: Option<ModalHit>,
    /// Workspace 鼠标悬停/按下目标；绘制与点击共用语义。
    pub workspace_hover: Option<WorkspaceHit>,
    pub workspace_pressed: Option<WorkspaceHit>,
    /// 本进程已提交的交互 id（ask / plan / permission）。提交后不能再被
    /// bootstrap 快照复活成幽灵面板；超时反馈必须能留在可见的 Agent 状态栏。
    suppressed_interactions: HashSet<String>,

    pub toasts: VecDeque<Toast>,
    /// 新建会话的 command_id → 发起时间（等 causation_id 关联）。
    pub pending_creates: HashMap<String, Instant>,
    pub session_list_cache: Vec<SessionSummary>,
    pub session_list_at: Option<Instant>,
    /// provider 目录（`provider.list` 快照）：`session.create` 强制
    /// `model_selection`（backend-v3），这是它的唯一权威来源。
    pub provider_catalog: session::ProviderCatalog,
    /// 目录是否已收到过至少一次快照。首启引导（「尚未配置任何 provider」）
    /// 只在拉到过目录之后才允许出现——连接早期目录还在路上，不能瞎报。
    pub provider_catalog_fetched: bool,
    session_list_refresh: session_ops::SessionListRefresh,
    /// `qaqh-tui resume` 的当前工作区过滤；普通启动为 `None`。
    pub session_cwd_filter: Option<String>,
    /// 无活动会话时的品牌首屏输入框。提交后才创建会话。
    pub draft_composer: Composer,
    /// 品牌首屏提交的首条消息：等 `SessionCreate` 落成后自动发送。
    pub pending_initial_prompt: Option<String>,
    pub startup_intent: StartupIntent,
    pub activity_cache: HashMap<String, ActivityState>,
    /// `SessionRequest::GetTodos` 在途集合（防重入）。
    todos_fetching: HashSet<String>,
    /// 配置读模型快照（`ConfigRequest::LoadFull` 的 typed 结果；写后与重连时重拉）。
    pub config: Option<ConfigDto>,
    pub local_config: crate::local_config::LocalConfig,
    pub(crate) local_store: Option<crate::local_config::Store>,
    pub(crate) local_dot_dim: bool,
    /// 两种账号档的最近快照（登录面板关闭后设置页仍要能显示状态与模型目录）。
    pub account: account::AccountBook,
    /// 工作区注册表快照（`workspace.list`）。管理台分组的数据源；空 = 注册表
    /// 未拉到或旧 daemon 无此服务，此时管理台退化为平面列表。
    pub workspaces: Vec<WorkspaceEntry>,
    /// workspace.list 在途标记（防重入，与 todos_fetching 同款）。
    pub(crate) workspaces_fetching: bool,
    /// settings 保存请求在途标记（防 config.save 双发——事故 R4）。
    pub settings_saving: bool,
    /// 右侧 workspace 面板开关（F4；窄终端自动隐藏）。
    pub show_workspace: bool,
    pub sidebar: sidebar_ops::SidebarState,
    pub terminal_width: u16,
    pub a2ui_collapsed: bool,
    pub active_a2ui_surface: usize,
    pub tracked_session_ids: HashSet<String>,
    /// todo 详情折叠（F6）。
    pub show_todo_detail: bool,
    pub last_tick: Instant,
    /// 粘贴护栏：按键洪流检测（抑制不支持括号粘贴终端的 Enter 自动发送）。
    pub paste_guard: PasteGuard,
    /// Ctrl+C 二次确认。
    pub quit_armed: Option<Instant>,
    /// 首页会话列表选中与归档显隐（tabs.is_empty() 时生效）。
    pub home_selected: usize,
    pub home_show_archived: bool,
    /// 一级斜杠菜单选中（Tab/↑↓ 循环）
    pub slash_selected: usize,
    /// 启动时的进程 cwd（hybrid 回退 3），捕获后不再随 cd 变化
    pub initial_cwd: Option<String>,
    /// 子代理观测视图栈：当前正在查看的子代理 session_id（None = 正常标签视图）。
    pub inspect: Option<String>,
    /// 正在跟踪 v2 stream的子代理 session_id 集（attach 后建立，终态后移除）。
    pub(crate) subagent_session_ids: HashSet<String>,
    /// M4（T15）：待交给 `$PAGER` 的文本——Ctrl+T 浮层按 `e` 置位；
    /// main.rs 主循环在帧间消费（挂起终端 → 分页器 → 恢复）。
    pub pending_pager: Option<String>,
    /// 普通画面变化只请求差分绘制，不清空终端。生命周期恢复由 terminal 层负责。
    pub(crate) redraw_requested: bool,
    status_minute: i64,
    /// 激活标签切换时刻（选中底色渐显用）；未切换时为 None。
    pub(crate) active_switch: Option<Instant>,
    /// 首页品牌画面的出现时刻：logo 入场扫光与示例 prompt 轮换的时间锚。
    pub(crate) brand_shown_at: Instant,
}

impl App {
    pub(crate) fn has_work_indicator(&self) -> bool {
        self.sessions.values().any(|session| {
            session.streaming.is_some() || session.activity == Some(ActivityState::Running)
        }) || self
            .activity_cache
            .values()
            .any(|state| *state == ActivityState::Running)
    }

    /// Tick 本身不是画面变化；全局动画时钟前进也不意味着需要绘制。
    /// 定时状态变化由 handle_tick 显式置脏，动画结束的收尾帧由 shell 保证。
    pub fn needs_draw(&self) -> bool {
        self.redraw_requested || self.is_animating()
    }

    /// 只为真正的动画保持快速 tick。Toast 是静态文案，列表刷新是异步结果驱动，
    /// 都不需要持续绘制；禁用动画时也不应为了 working 状态空转。
    pub fn is_animating(&self) -> bool {
        if !anim::enabled() || self.local_config.performance_mode {
            return false;
        }
        // 任何会话仍在工作或流式（菊花/正文都在动），或有滚动 tween 未收敛。
        if self.sessions.values().any(|session| {
            session.streaming.is_some()
                || session.activity == Some(ActivityState::Running)
                || session.scroll.tween_active()
        }) {
            return true;
        }
        // 选中底色渐显窗口内。
        if self
            .active_switch
            .is_some_and(|at| at.elapsed().as_millis() < crate::app::anim::TAB_FADE_MS)
        {
            return true;
        }
        // 侧栏也可能展示未打开标签的 working 会话。
        if self
            .activity_cache
            .values()
            .any(|state| *state == ActivityState::Running)
        {
            return true;
        }
        // 首页有 logo 入场与示例 prompt 扫光。
        if self.tabs.is_empty() {
            return true;
        }
        false
    }
}

impl App {
    pub fn new(runtime: Arc<Runtime>, msg_tx: tokio::sync::mpsc::UnboundedSender<AppMsg>) -> Self {
        Self::new_with_cwd(
            runtime,
            msg_tx,
            std::env::current_dir()
                .ok()
                .map(|p| p.to_string_lossy().into_owned()),
        )
    }

    /// **测试用构造**：没有连接的 `Runtime` 替身 + 一条可观察的 `AppMsg` 通道。
    ///
    /// 返回 `(App, rx)`：测试从 `rx` 读回后台任务投递的结果（例如
    /// `ActionResult::Uploaded { session_id, .. }` 里的归属 session_id）。只用于 `App` 层
    /// 按键/事件路径的单测——`overlay_key`、`handle`、`upload_attachment` 这些
    /// 以前只能靠纯函数间接覆盖的路径。
    #[cfg(test)]
    pub fn new_for_test() -> (Self, tokio::sync::mpsc::UnboundedReceiver<AppMsg>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let app = Self::new_with_cwd(Runtime::stub_for_test(), tx, None);
        (app, rx)
    }

    pub fn new_with_cwd(
        runtime: Arc<Runtime>,
        msg_tx: tokio::sync::mpsc::UnboundedSender<AppMsg>,
        initial_cwd: Option<String>,
    ) -> Self {
        Self {
            quit: false,
            runtime,
            msg_tx,
            tabs: Vec::new(),
            sessions: HashMap::new(),
            teams: HashMap::new(),
            pending_team_status: BTreeMap::new(),
            provider_catalog: session::ProviderCatalog::default(),
            provider_catalog_fetched: false,
            active: 0,
            overlays: Vec::new(),
            conn_phase: ConnPhase::Opening,
            epoch: String::new(),
            last_rejected_send: None,
            conn_error: None,
            stream_issues: StreamIssues::default(),
            modal_hover: None,
            modal_pressed: None,
            workspace_hover: None,
            workspace_pressed: None,
            suppressed_interactions: HashSet::new(),
            toasts: VecDeque::new(),
            pending_creates: HashMap::new(),
            session_list_cache: Vec::new(),
            session_list_at: None,
            session_list_refresh: session_ops::SessionListRefresh::default(),
            session_cwd_filter: None,
            draft_composer: Composer::default(),
            pending_initial_prompt: None,
            startup_intent: StartupIntent::New,
            activity_cache: HashMap::new(),
            todos_fetching: HashSet::new(),
            config: None,
            local_config: crate::local_config::LocalConfig::default(),
            local_store: None,
            local_dot_dim: false,
            account: account::AccountBook::default(),
            workspaces: Vec::new(),
            workspaces_fetching: false,
            settings_saving: false,
            show_workspace: true,
            sidebar: sidebar_ops::SidebarState::default(),
            terminal_width: 0,
            a2ui_collapsed: false,
            active_a2ui_surface: 0,
            tracked_session_ids: HashSet::new(),
            show_todo_detail: true,
            last_tick: Instant::now(),
            paste_guard: PasteGuard::default(),
            quit_armed: None,
            home_selected: 0,
            home_show_archived: false,
            slash_selected: 0,
            initial_cwd,
            inspect: None,
            subagent_session_ids: HashSet::new(),
            pending_pager: None,
            redraw_requested: false,
            status_minute: chrono::Local::now().timestamp().div_euclid(60),
            active_switch: None,
            brand_shown_at: Instant::now(),
        }
    }

    /// 切换激活标签（**唯一入口**：记录选中底色渐显的时间锚，sidebar 绘制
    /// 据此对选中行做 120ms 的颜色插值）。
    pub(crate) fn select_tab(&mut self, index: usize) {
        if self.active != index {
            self.active = index;
            self.active_switch = Some(Instant::now());
        }
    }
}

pub fn truncate_str(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        format!(
            "{}…",
            s.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

/// 当前 Unix 毫秒（v3 事件帧不携带墙钟；输出速率的端点用到达时刻近似）。
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::v3_fixtures as fx;

    fn app() -> (App, tokio::sync::mpsc::UnboundedReceiver<AppMsg>) {
        App::new_for_test()
    }

    fn open(app: &mut App) {
        let session_id = fx::session_id().as_str().to_owned();
        app.sessions
            .insert(session_id.clone(), SessionState::new(session_id.clone()));
        app.tabs.push(session_id);
        app.active = 0;
    }

    fn session(app: &App) -> &SessionState {
        app.sessions
            .get(fx::session_id().as_str())
            .expect("会话应已打开")
    }

    fn session_mut(app: &mut App) -> &mut SessionState {
        let key = fx::session_id().as_str().to_owned();
        app.sessions.get_mut(&key).expect("会话应已打开")
    }

    /// **游标闸**：低于水位的重放帧必须被丢弃，`ResyncRequired` 之后一律关闸。
    ///
    /// 反证：把 `EventCursor::accept` 换成无条件 `true`，第一条断言立刻变红；
    /// 去掉 `awaiting_resync` 判定，第二条变红。
    #[test]
    fn event_cursor_drops_replayed_frames_and_gates_after_resync() {
        let mut cursor = session::EventCursor::default();
        let first = fx::frame(5, fx::answer_delta("b1", "第一条"));
        assert!(cursor.accept(&first), "首帧必须放行");
        assert_eq!(cursor.last_seq, 5);

        let replay = fx::frame(5, fx::answer_delta("b1", "重放"));
        assert!(!cursor.accept(&replay), "同 seq 的重放必须丢弃");
        let older = fx::frame(4, fx::answer_delta("b1", "更旧"));
        assert!(!cursor.accept(&older), "更旧的帧必须丢弃");

        cursor.require_resync(9);
        assert!(cursor.awaiting_resync, "resync 必须关闸");
        let fresh = fx::frame(6, fx::answer_delta("b1", "新帧"));
        assert!(!cursor.accept(&fresh), "关闸期间任何增量都不得摄入");

        let mut snapshot = fx::snapshot();
        snapshot.seq = 6;
        snapshot.timeline_epoch = 9;
        cursor.rebaseline(&snapshot);
        assert!(!cursor.awaiting_resync, "快照落地必须放闸");
        assert!(cursor.accept(&fx::frame(7, fx::answer_delta("b1", "继续"))));
    }

    /// **断流防活锁回归**：收到 `ResyncRequired` 时绝不能硬传 `since_seq = 0` 抢跑重连；
    /// 必须先关闸停流并等 `Bootstrap` 落地，再用权威 `snapshot.seq` 重订流（且连续缺口退避递增）。
    #[test]
    fn resync_required_waits_for_snapshot_seq_before_restarting_stream() {
        let (mut app, _rx) = app();
        open(&mut app);
        let sid = fx::session_id().as_str().to_owned();
        app.tracked_session_ids.insert(sid.clone());
        let _ = app.runtime.take_recorded_starts();

        // 1. 收到 CursorGap：立即关闸，绝不调用 restart_stream(..., 0)。
        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: sid.clone(),
            frame: Box::new(fx::frame(
                10,
                SessionEvent::ResyncRequired {
                    session_id: fx::session_id(),
                    reason: crate::protocol::ResyncReason::CursorGap,
                    timeline_epoch: 2,
                },
            )),
        }));
        assert!(session(&app).cursor.awaiting_resync);
        assert_eq!(
            session(&app).cursor.resync_backoff(),
            Duration::ZERO,
            "首次 resync 应 0ms 立即恢复"
        );
        assert!(
            app.runtime.take_recorded_starts().is_empty(),
            "收到 ResyncRequired 时严禁立即以 since_seq=0 重启流"
        );

        // 2. 快照落地后以权威 seq=42 重启流。
        let mut snapshot = fx::snapshot();
        snapshot.seq = 42;
        snapshot.timeline_epoch = 2;
        app.handle(AppMsg::Action(ActionResult::Bootstrap {
            session_id: sid.clone(),
            result: Ok(Box::new(snapshot.clone())),
        }));
        assert!(!session(&app).cursor.awaiting_resync);
        assert_eq!(app.runtime.take_recorded_starts(), vec![(sid.clone(), 42)]);

        // 3. 正常态下再次收到冗余 Bootstrap 不得重复重启流。
        app.handle(AppMsg::Action(ActionResult::Bootstrap {
            session_id: sid.clone(),
            result: Ok(Box::new(snapshot)),
        }));
        assert!(app.runtime.take_recorded_starts().is_empty());

        // 4. 若未经过正常帧而连续触发 ResyncRequired，退避必须生效，并在 accept 正常帧后清零。
        for _ in 0..2 {
            app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
                session_id: sid.clone(),
                frame: Box::new(fx::frame(
                    43,
                    SessionEvent::ResyncRequired {
                        session_id: fx::session_id(),
                        reason: crate::protocol::ResyncReason::CursorGap,
                        timeline_epoch: 2,
                    },
                )),
            }));
        }
        assert!(
            session(&app).cursor.resync_backoff() >= Duration::from_millis(500),
            "连续 resync 必须触发退避防风暴"
        );
        let mut recovered = fx::snapshot();
        recovered.seq = 50;
        app.handle(AppMsg::Action(ActionResult::Bootstrap {
            session_id: sid.clone(),
            result: Ok(Box::new(recovered)),
        }));
        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: sid,
            frame: Box::new(fx::frame(51, fx::answer_delta("b1", "恢复"))),
        }));
        assert_eq!(session(&app).cursor.resync_backoff(), Duration::ZERO);
    }

    /// **快照投影**：快照里的块/工具/回合终态必须一次投影到位。
    ///
    /// 反证：把 `apply_snapshot` 里的 `replace_from_snapshot` 去掉，下面三条断言
    /// （回合数 / 块文本 / 工具终态）同时变红。
    #[test]
    fn bootstrap_applies_snapshot_turns_blocks_and_tools() {
        let (mut app, _rx) = app();
        open(&mut app);
        let mut snapshot = fx::snapshot();
        snapshot.turns = vec![
            fx::turn_summary("t1", 1, Some(crate::protocol::TurnTerminal::Completed)),
            fx::turn_summary("t2", 2, None),
        ];
        snapshot.tail_blocks = vec![
            fx::user_block("b1", "t1", 1, "跑一下测试"),
            fx::answer_block("b2", "t1", 2, "跑完了"),
            fx::tool_block("b3", "t2", 3, "c1"),
        ];
        snapshot.tool_calls = vec![fx::tool_view(
            "c1",
            "t2",
            "bash",
            crate::protocol::ToolCallStatus::Succeeded,
        )];
        app.handle(AppMsg::Action(ActionResult::Bootstrap {
            session_id: fx::session_id().as_str().to_owned(),
            result: Ok(Box::new(snapshot)),
        }));

        let state = session(&app);
        assert_eq!(state.timeline.turns.len(), 2, "两个回合都必须投影");
        assert_eq!(state.timeline.turns[0].user_text, "跑一下测试");
        assert!(
            state.timeline.turns[0].sealed,
            "带终态的回合必须封口（否则 spinner 永不收口）"
        );
        let tool = state.timeline.turns[1].rounds[0].blocks[0]
            .tool
            .as_ref()
            .expect("工具块必须带上工具卡");
        assert_eq!(tool.name, "bash");
        assert_eq!(
            tool.state,
            crate::app::transcript_view::TimelineToolState::Succeeded
        );
    }

    /// **流式归位**：`AnswerDelta` 先于 `TimelineAppended` 到达时块落在最新回合，
    /// 权威 `TimelineAppended` 到达后仍在同一回合（不得复制成两块）。
    #[test]
    fn streamed_block_is_rehomed_without_duplication() {
        let (mut app, _rx) = app();
        open(&mut app);
        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: fx::session_id().as_str().to_owned(),
            frame: Box::new(fx::frame(1, fx::turn_started("t1", 1_757_800_000_000))),
        }));
        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: fx::session_id().as_str().to_owned(),
            frame: Box::new(fx::frame(2, fx::answer_delta("b1", "你好"))),
        }));
        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: fx::session_id().as_str().to_owned(),
            frame: Box::new(fx::frame(3, fx::block_final("b1", "你好，世界"))),
        }));

        let state = session(&app);
        let blocks = &state.timeline.turns[0].rounds[0].blocks;
        assert_eq!(blocks.len(), 1, "同 id 的块不得复制");
        assert_eq!(blocks[0].text, "你好，世界", "定稿全文必须覆盖增量");
    }

    /// **整枝**：`TimelineTruncated` 按权威集合删回合，并解开指向它的 pin。
    #[test]
    fn timeline_truncated_removes_turns_and_clears_pins() {
        let (mut app, _rx) = app();
        open(&mut app);
        session_mut(&mut app)
            .timeline
            .turns
            .push(crate::app::timeline_model::Turn {
                turn_id: "t1".into(),
                turn_index: Some(1),
                started_at_ms: None,
                user_text: "第一轮".into(),
                state: crate::app::transcript_view::TimelineTurnState::Completed,
                failure: None,
                sealed: true,
                offloaded: false,
                thinking: Default::default(),
                rounds: Vec::new(),
            });
        session_mut(&mut app).pinned_user_turn = Some("t1".into());

        app.handle(AppMsg::Runtime(RuntimeMsg::SessionEvent {
            session_id: fx::session_id().as_str().to_owned(),
            frame: Box::new(fx::frame(
                1,
                SessionEvent::TimelineTruncated {
                    session_id: fx::session_id(),
                    from_turn_id: fx::turn_id("t1"),
                    removed_turn_ids: vec![fx::turn_id("t1")],
                    timeline_epoch: 2,
                },
            )),
        }));

        let state = session(&app);
        assert!(state.timeline.turns.is_empty(), "被删回合必须整枝");
        assert!(
            state.pinned_user_turn.is_none(),
            "指向已删回合的 pin 必须解开"
        );
        assert_eq!(state.cursor.timeline_epoch(), 2, "代际必须跟随事件");
    }

    /// **Ask 面板**：V3 的结构化多题直供 → 面板题目数与模式。
    #[test]
    fn ask_panel_from_view_keeps_all_questions() {
        let interaction = InteractionView {
            interaction_id: crate::protocol::InteractionId::new("i1").expect("id"),
            turn_id: None,
            kind: InteractionKind::Ask,
            tool_call_id: None,
            title: "确认".into(),
            body: "请回答".into(),
            options: Vec::new(),
            choices: Vec::new(),
            questions: vec![
                crate::protocol::AskQuestionView {
                    id: "q1".into(),
                    prompt: "先做哪个？".into(),
                    options: vec!["A".into(), "B".into()],
                    allow_free_text: true,
                    multiple: false,
                },
                crate::protocol::AskQuestionView {
                    id: "q2".into(),
                    prompt: "还有什么？".into(),
                    options: Vec::new(),
                    allow_free_text: true,
                    multiple: false,
                },
            ],
            permission: None,
            auth: None,
            expires_at_ms: None,
        };
        let (mode, questions) = ask_panel_from_view(&interaction);
        assert_eq!(mode, session::AskMode::Batch);
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].id, "q1");
        assert_eq!(questions[0].options, vec!["A".to_string(), "B".to_string()]);
    }

    /// **空题目兜底**：零题目的 Ask 也必须给一道自由文本题（空面板会吞掉按键）。
    #[test]
    fn ask_panel_from_view_falls_back_to_free_text() {
        let interaction = InteractionView {
            interaction_id: crate::protocol::InteractionId::new("i2").expect("id"),
            turn_id: None,
            kind: InteractionKind::Ask,
            tool_call_id: None,
            title: "确认".into(),
            body: "继续吗".into(),
            options: vec!["是".into()],
            choices: Vec::new(),
            questions: Vec::new(),
            permission: None,
            auth: None,
            expires_at_ms: None,
        };
        let (mode, questions) = ask_panel_from_view(&interaction);
        assert_eq!(mode, session::AskMode::Single);
        assert_eq!(questions.len(), 1);
        assert!(questions[0].allow_custom);
    }

    /// **审批面板**：结构化字段逐项投影（类别/风险词表）。
    #[test]
    fn permission_panel_from_view_maps_category_and_risk() {
        let view = crate::protocol::PermissionRequestView {
            tool_name: "bash".into(),
            action_summary: Some("rm -rf build".into()),
            justification: None,
            reason: "需要写权限".into(),
            paths: vec!["build".into()],
            category: "exec".into(),
            level: 3,
            risk: "high".into(),
            consequence: "会删除构建产物".into(),
        };
        let panel = PermissionPanel::from_request_view("int_1", "c1", &view);
        assert_eq!(panel.category, session::PermissionCategory::Exec);
        assert_eq!(panel.risk, session::PermissionRisk::High);
        assert_eq!(panel.tool_call_id, "c1");
        assert_eq!(panel.paths, vec!["build".to_string()]);
    }

    /// **失败要出声**：命令失败必须落一条 Error toast（不许静默）。
    #[test]
    fn ack_failure_raises_visible_toast() {
        let (mut app, _rx) = app();
        open(&mut app);
        app.handle(AppMsg::Action(ActionResult::Ack {
            session_id: Some(fx::session_id().as_str().to_owned()),
            label: "发送",
            result: Err("daemon 拒绝".into()),
        }));
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.level == NoticeLevel::Error && toast.text.contains("发送")),
            "失败必须可见：{:?}",
            app.toasts
        );
    }

    /// 相位派生：流告警只把「就绪」细化为「就绪但有流告警」，不降级成 `Lost`
    /// （连接本身还在，控制面照常可用）；`Lost` 才保留连接级错误文案。
    #[test]
    fn stream_issue_refines_ready_phase_without_losing_it() {
        let mut issues = StreamIssues::default();
        issues.raise(StreamKey::Session("s1".into()), "重连中".to_string());
        let (phase, error) = reconcile_conn(&ConnPhase::Ready, &issues, None);
        assert_eq!(phase, ConnPhase::ReadyWithIssue, "单流告警不是连接丢失");
        assert_eq!(error.as_deref(), Some("重连中"), "告警文案必须上屏");

        let mut issues = StreamIssues::default();
        issues.raise(StreamKey::Session("s1".into()), "重连中".to_string());
        let (phase, error) = reconcile_conn(&ConnPhase::Lost, &issues, Some("连接断了".into()));
        assert_eq!(phase, ConnPhase::Lost);
        assert_eq!(
            error.as_deref(),
            Some("连接断了"),
            "Lost 必须保留连接级原因而不是被流告警顶掉"
        );
    }

    /// 截断工具输出时的字符串边界安全（UTF-8 不得被切断）。
    ///
    /// 阶梯约定：超长时给 `max - 1` 个字符 + 省略号（总宽 = `max` 列）。
    #[test]
    fn truncate_str_keeps_char_boundaries() {
        assert_eq!(truncate_str("中文字符", 2), "中…");
        assert_eq!(truncate_str("中文字符", 3), "中文…");
        assert_eq!(truncate_str("abc", 10), "abc");
    }
}
